import { useEffect, useMemo, useReducer, useRef, useState } from "react";
import { AlertTriangle, CheckCircle2, ChevronDown, ChevronRight, FolderOpen, Loader2 } from "lucide-react";

import { useI18n, type MessageKey, type MessageValues } from "@/i18n";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { ModalOverlay } from "@/components/ui/ModalOverlay";
import { CollapsiblePanel } from "@/components/ui/CollapsiblePanel";
import { OpticalPreparationStatus } from "@/components/OpticalPreparationStatus";
import { formatByteSize } from "@/lib/formatByteSize";
import { shouldShowResetToDefaultDir } from "@/lib/lastDownloadDir";
import {
  lookupApplicationS1BurstEsdNeighbors,
  planApplicationS1BurstSafe,
  preflightNisarSubsetBatchV2,
  type Bbox,
  type SceneRow,
} from "@/lib/bridge";
import {
  landsatContentSelectionLabel,
  landsatHasSurfaceTemperature,
  landsatSelectionSizeBytes,
  type LandsatContentSelection,
} from "@/lib/landsatAssetSelection";
import { landsatAssetDisplayName, landsatAssetRoleLabel } from "@/lib/landsatAssetDetails";
import type {
  AccountId,
  BatchSelectionPredicate,
  ExistingDownloadFileProblem,
  ExistingDownloadFileState,
  ExistingDownloadPrecheckResult,
} from "@/shell/api/types";
import { truncateMiddle } from "@/shell/api/rowProjection";
import type {
  DesktopApplicationError,
  DesktopLandsatAssetDetail,
  DesktopS1BurstEsdNeighborLookupRequest,
  DesktopS1BurstEsdNeighborLookupResponse,
  DesktopS1BurstSafePlanReport,
  DesktopS1BurstSafePlanRequest,
} from "@/lib/desktopShellBridge";
import {
  SENTINEL2_L1C_BANDS,
  SENTINEL2_REFLECTANCE_BANDS,
  hlsBandOptionsForProduct,
  sentinel2BandPresetLabel,
  type HlsBandPreset,
  type Sentinel2BandPreset,
} from "@/lib/sentinel2BandSelection";
import {
  beginDownloadDestinationConfirmation,
  downloadDestinationConfirmationReducer,
  inferUnifiedDatasetFamily,
  isSentinel1CompanionEligible,
  type ConfirmedDownloadTaskDraft,
  type DownloadAcquisitionDraft,
  type DownloadAllMatchTrackSummary,
} from "@/lib/downloadDestinationConfirmation";
import {
  estimateNisarSubsetBatch,
  formatNisarSubsetEstimateSummary,
} from "@/lib/nisarSubsetEstimate";
import {
  autoCompleteS1BurstSafeEsdNeighbors,
  buildS1BurstEsdAnchorsFromGroups,
  formatS1TrackSubdir,
  joinPreviewSubdirPath,
  resolveFinalCompanionBurstScenes,
  type S1BurstTrackGroupSummary,
  normalizeS1PassDirection,
  s1BurstEsdNeighborToSceneRow,
  summarizeS1BurstTracks,
} from "@/lib/s1BurstSafePlanFallback";
import { CATALOG_METADATA_REGISTRY } from "@/lib/dataSourceCatalogLogic";
import {
  formatHumanSceneLabel,
  isTemporarySystemDownloadPath,
} from "@/lib/storagePathValidation";

function precheckLabel(item: { file_name: string; scene_id: string }) {
  return /^\d+\.(?:tiff?|xml)$/i.test(item.file_name)
    ? `${item.scene_id}/${item.file_name}`
    : truncateMiddle(item.file_name || item.scene_id, 22, 16);
}

function acquisitionSummary(
  draft: DownloadAcquisitionDraft,
  t: (key: MessageKey, values?: MessageValues) => string,
  activeResourceId?: string | null,
): { label: string; details: string[] } {
  if (draft.acquisition.kind === "nisar_subset") {
    const parameters = draft.acquisition.frozenParameters;
    const frequency = typeof parameters.frequency === "string" ? parameters.frequency : "—";
    const polarizations = Array.isArray(parameters.polarizations)
      ? parameters.polarizations.filter((value): value is string => typeof value === "string")
      : [];
    return {
      label: t("panels.downloadDestination.nisarSubset"),
      details: [
        t("panels.downloadDestination.frequency", { value: frequency }),
        t("panels.downloadDestination.polarizations", { value: polarizations.join(" + ") || "—" }),
        t("panels.downloadDestination.clientDerived"),
      ],
    };
  }
  if (draft.acquisition.kind === "sentinel1") {
    const parameters = draft.acquisition.frozenParameters;
    const details: string[] = [];
    if (parameters.download_orbit === true) details.push(t("panels.downloadDestination.companionOrbit"));
    if (parameters.request_gacos === true) details.push(t("panels.downloadDestination.companionGacos"));
    return { label: "Sentinel-1 SLC", details };
  }
  if (draft.acquisition.kind === "sentinel2") {
    const parameters = draft.acquisition.frozenParameters;
    const delivery = parameters.delivery_form === "analysis_bands" ? "analysis_bands" : "safe_archive";
    const isL1c = parameters.product_level === "l1c";
    const selectedBandKeys = Array.isArray(parameters.selected_band_keys)
      ? parameters.selected_band_keys.filter((value): value is string => typeof value === "string")
      : [];
    return {
      label: isL1c ? "Sentinel-2 L1C" : "Sentinel-2 L2A",
      details: [
        delivery === "safe_archive"
          ? t("panels.downloadDestination.deliverySafe")
          : t("panels.downloadDestination.deliveryAnalysisBands", { bands: selectedBandKeys.length }),
      ],
    };
  }
  if (draft.acquisition.kind === "hls") {
    const parameters = draft.acquisition.frozenParameters;
    const product = parameters.hls_product === "L30" ? "L30" : "S30";
    const selectedBandKeys = Array.isArray(parameters.selected_band_keys)
      ? parameters.selected_band_keys.filter((value): value is string => typeof value === "string")
      : [];
    return {
      label: product === "L30" ? "HLS L30 (Landsat 30 m)" : "HLS S30 (Sentinel-2 30 m)",
      details: [
        t("panels.downloadDestination.deliveryAnalysisBands", { bands: selectedBandKeys.length }),
      ],
    };
  }
  if (draft.acquisition.kind === "landsat") {
    const parameters = draft.acquisition.frozenParameters;
    const delivery = parameters.delivery_form;
    const selection = (["surface_reflectance", "surface_temperature", "custom"].includes(String(parameters.content_selection))
      ? parameters.content_selection
      : "all") as LandsatContentSelection;
    const selectedAssetKeys = Array.isArray(parameters.selected_asset_keys)
      ? parameters.selected_asset_keys.filter((value): value is string => typeof value === "string")
      : [];
    return {
      label: "Landsat Collection 2 Level-2",
      details: [
        selectedAssetKeys.length > 0
          ? t("panels.downloadDestination.landsatContentFiles", { selection: landsatContentSelectionLabel(selection), files: selectedAssetKeys.length })
          : t("panels.downloadDestination.landsatContent", { selection: landsatContentSelectionLabel(selection) }),
        delivery === "official_archive"
          ? t("panels.downloadDestination.deliveryOfficialArchive")
          : t("panels.downloadDestination.deliveryExpandedFiles"),
      ],
    };
  }
  if (draft.acquisition.kind === "burst") {
    const parameters = draft.acquisition.frozenParameters;
    const details: string[] = [];
    if (parameters.download_orbit === true) details.push(t("panels.downloadDestination.companionOrbit"));
    if (parameters.request_gacos === true) details.push(t("panels.downloadDestination.companionGacos"));
    return { label: "Sentinel-1 SLC-BURST", details };
  }
  if (draft.acquisition.kind === "generic_sar") {
    const parameters = draft.acquisition.frozenParameters;
    if (parameters.dedicated_geodata === true && typeof parameters.dataset_label === "string") {
      const details: string[] = [];
      if (parameters.dedicated_action === "xyz_tiles") {
        if (typeof parameters.tile_source_label === "string" && parameters.tile_source_label.trim()) {
          details.push(t("panels.downloadDestination.xyzTileSource", { label: parameters.tile_source_label }));
        }
        if (typeof parameters.zoom_label === "string" && parameters.zoom_label.trim()) {
          details.push(t("panels.downloadDestination.xyzZoomLevel", { label: parameters.zoom_label }));
        }
        if (parameters.export_format_mixed === true) {
          details.push(t("panels.downloadDestination.xyzExportFormatMixed"));
        } else if (typeof parameters.export_format === "string" && parameters.export_format.trim()) {
          details.push(t("panels.downloadDestination.xyzExportFormat", { format: parameters.export_format }));
        }
        if (parameters.clip_to_aoi_mixed === true) {
          details.push(t("panels.downloadDestination.xyzClipToAoiMixed"));
        } else if (parameters.clip_to_aoi === true) {
          details.push(t("panels.downloadDestination.xyzClipToAoi"));
        }
        if (parameters.max_qps_mixed === true) {
          details.push(t("panels.downloadDestination.xyzMaxQpsMixed"));
        } else if (typeof parameters.max_qps === "number" && parameters.max_qps > 0) {
          details.push(t("panels.downloadDestination.xyzMaxQps", { qps: parameters.max_qps }));
        }
        if (parameters.resume === true) {
          details.push(t("panels.downloadDestination.xyzResume"));
        }
        if (typeof parameters.output_crs === "string" && parameters.output_crs.trim()) {
          details.push(t("panels.downloadDestination.xyzOutputCrs", { crs: parameters.output_crs }));
        }
        if (typeof parameters.overlay_source === "string" && parameters.overlay_source.trim()) {
          details.push(t("panels.downloadDestination.xyzOverlaySource", { overlay: parameters.overlay_source }));
        }
        if (
          Array.isArray(parameters.custom_header_names) &&
          parameters.custom_header_names.length > 0
        ) {
          details.push(
            t("panels.downloadDestination.xyzCustomHeaders", {
              count: parameters.custom_header_names.length,
              names: parameters.custom_header_names.join(", "),
            }),
          );
        }
        return { label: parameters.dataset_label, details };
      }
      if (parameters.dedicated_action === "dem_download") {
        if (typeof parameters.tile_count === "number" && parameters.tile_count > 0) {
          details.push(t("panels.downloadDestination.demTileCount", { count: parameters.tile_count }));
        }
        if (typeof parameters.product_level === "string" && parameters.product_level.trim()) {
          details.push(t("panels.downloadDestination.demElevationDatum", { datum: parameters.product_level }));
        }
        return { label: parameters.dataset_label, details };
      }
      if (parameters.dedicated_action === "orbit_download") {
        if (typeof parameters.orbit_scene_count === "number" && parameters.orbit_scene_count > 0) {
          details.push(t("panels.downloadDestination.orbitSceneCount", { count: parameters.orbit_scene_count }));
        }
        return { label: parameters.dataset_label, details };
      }
      if (typeof parameters.product_level === "string" && parameters.product_level.trim()) {
        details.push(t("panels.downloadDestination.genericProductLevel", { level: parameters.product_level }));
      }
      if (typeof parameters.estimated_total_bytes === "number" && parameters.estimated_total_bytes > 0) {
        details.push(t("panels.downloadDestination.genericEstimatedSize", { size: formatByteSize(parameters.estimated_total_bytes) }));
      }
      return { label: parameters.dataset_label, details };
    }
    const details: string[] = [];
    const catalogLabel = activeResourceId ? CATALOG_METADATA_REGISTRY[activeResourceId]?.name : undefined;
    if (catalogLabel) details.push(catalogLabel);
    if (parameters.download_orbit === true) details.push(t("panels.downloadDestination.companionOrbit"));
    return { label: t("panels.downloadDestination.dataProduct"), details };
  }
  return { label: draft.acquisition.kind, details: [] };
}

export interface DownloadDestinationConfirmationProps {
  draft: DownloadAcquisitionDraft;
  chooseDirectory: (currentDir?: string) => Promise<string | null>;
  defaultOutputRoot?: string | null;
  onCancel: () => void;
  onCancelPreparation?: () => Promise<void>;
  preparationRequestId?: string;
  onConfirm: (
    draft: ConfirmedDownloadTaskDraft,
    companions?: {
      includeDem: boolean;
      demConvertToWgs84Ellipsoid: boolean;
      demExportSarscape: boolean;
    },
  ) => Promise<void>;
  selectedScenes?: SceneRow[];
  candidateScenes?: readonly SceneRow[];
  aoiBbox?: Bbox | null;
  aoiGeometry?: Record<string, unknown> | null;
  activeResourceId?: string | null;
  onConfirmNisarSubset?: (opts: {
    frequency: "A" | "B";
    polarizations: string[];
    outputDir: string;
  }) => Promise<void>;
  onConfirmOpticalDelivery?: (opts: {
    deliveryMode: "cog_subset" | "archive";
    bands?: string[];
    outputDir: string;
  }) => Promise<void>;
  onConfirmSarCompanions?: (opts: {
    includeOrbit: boolean;
    includeGacos: boolean;
    includeDem: boolean;
    demConvertToWgs84Ellipsoid?: boolean;
    demExportSarscape?: boolean;
    outputDir: string;
    scenes?: readonly SceneRow[];
    envelopeScenes?: boolean;
  }) => Promise<void>;
  /** When true, the regular `onConfirm` branch owns deferred companion execution (non-blocking handoff). */
  deferCompanionsToOnConfirm?: boolean;
  duplicateMatches?: { scene_id: string; path: string; size_bytes?: number }[];
  precheckResult?: ExistingDownloadPrecheckResult | null;
  precheckLoading?: boolean;
  duplicatePolicy?: "skip" | "overwrite";
  onDuplicatePolicyChange?: (p: "skip" | "overwrite") => void;
  onOutputRootChange?: (dir: string) => void;
  onGroupByTrackSubdirChange?: (enabled: boolean) => void;
  onPrecheckFilterChange?: (filter: {
    selectedIds: readonly string[] | null;
    predicate: BatchSelectionPredicate | null;
  }) => void;
  onAllMatchPredicateChange?: (predicate: BatchSelectionPredicate | null) => void;
  lookupS1BurstEsdNeighbors?: (
    request: DesktopS1BurstEsdNeighborLookupRequest,
  ) => Promise<DesktopS1BurstEsdNeighborLookupResponse | DesktopApplicationError>;
  planS1BurstSafe?: (
    request: DesktopS1BurstSafePlanRequest,
  ) => Promise<DesktopS1BurstSafePlanReport>;
  onOpenAccountSettings?: (accountId?: AccountId) => void;
}

const NISAR_POL_OPTIONS = ["HH", "HV", "VV", "VH"] as const;
const RADIO_INPUT_CLASS =
  "h-4 w-4 shrink-0 appearance-none rounded-full border border-sp-line bg-sp-surface checked:border-[5px] checked:border-sp-accent-strong focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sp-accent focus-visible:ring-offset-1 disabled:cursor-not-allowed disabled:opacity-60 cursor-pointer";

export function DownloadDestinationConfirmation({
  draft,
  chooseDirectory,
  defaultOutputRoot,
  onCancel,
  onCancelPreparation,
  preparationRequestId,
  onConfirm,
  selectedScenes,
  candidateScenes,
  aoiBbox,
  aoiGeometry,
  activeResourceId,
  onConfirmNisarSubset,
  onConfirmOpticalDelivery,
  onConfirmSarCompanions,
  deferCompanionsToOnConfirm = false,
  duplicateMatches,
  precheckResult,
  precheckLoading,
  duplicatePolicy,
  onDuplicatePolicyChange,
  onOutputRootChange,
  onGroupByTrackSubdirChange,
  onPrecheckFilterChange,
  onAllMatchPredicateChange,
  lookupS1BurstEsdNeighbors,
  planS1BurstSafe,
  onOpenAccountSettings,
}: DownloadDestinationConfirmationProps) {
  const { t } = useI18n();
  const effActiveResourceId = draft.frozenResourceId ?? activeResourceId;
  const effAoiBbox = draft.frozenAoiBbox !== undefined ? draft.frozenAoiBbox : aoiBbox;
  const effAoiGeometry =
    draft.frozenAoiGeometry !== undefined ? draft.frozenAoiGeometry : aoiGeometry;
  const effSelectedScenes = draft.frozenSelectedScenes ?? selectedScenes;
  const [state, dispatch] = useReducer(
    downloadDestinationConfirmationReducer,
    draft,
    beginDownloadDestinationConfirmation,
  );
  const computeDraftIdentity = (target: DownloadAcquisitionDraft): string => {
    let hash = 2166136261;
    for (const id of target.selectedProductIds) {
      for (let i = 0; i < id.length; i += 1) {
        hash ^= id.charCodeAt(i);
        hash = Math.imul(hash, 16777619);
      }
    }
    return `${target.sourceBatchId}:${target.sourceBatchRevision}:${target.selectionScope}:${target.selectedProductIds.length}:${hash >>> 0}`;
  };
  const userEditedOutputRootRef = useRef(false);
  const prevDraftPrefillRef = useRef(draft.destinationPrefill);
  const prevDraftIdentityRef = useRef(computeDraftIdentity(draft));
  const lastAppliedAllMatchRef = useRef<{
    preview: DownloadAcquisitionDraft["allMatchPreview"];
    predicate: DownloadAcquisitionDraft["allMatchPredicate"];
  }>({
    preview: draft.allMatchPreview,
    predicate: draft.allMatchPredicate ?? null,
  });
  useEffect(() => {
    const nextIdentity = computeDraftIdentity(draft);
    if (prevDraftIdentityRef.current !== nextIdentity) {
      prevDraftIdentityRef.current = nextIdentity;
      userEditedOutputRootRef.current = false;
      prevDraftPrefillRef.current = draft.destinationPrefill;
      lastAppliedAllMatchRef.current = {
        preview: draft.allMatchPreview,
        predicate: draft.allMatchPredicate ?? null,
      };
      return;
    }
    if (prevDraftPrefillRef.current !== draft.destinationPrefill) {
      if (userEditedOutputRootRef.current) {
        prevDraftPrefillRef.current = draft.destinationPrefill;
        return;
      }
      // Defer applying incoming prefill until reviewing resumes (e.g., after
      // the native directory picker closes without a user selection).
      if (state.status !== "reviewing") {
        return;
      }
      prevDraftPrefillRef.current = draft.destinationPrefill;
      dispatch({ type: "output_root_changed", outputRoot: draft.destinationPrefill });
      onOutputRootChange?.(draft.destinationPrefill);
    }
  }, [draft, state.status, onOutputRootChange]);
  const isAllMatchPreviewLoading =
    state.status !== "idle" ? Boolean(state.draft.allMatchPreviewLoading) : false;
  const incomingAllMatchPreviewLoading =
    draft.selectionScope === "all_matching" && Boolean(draft.allMatchPreviewLoading);
  useEffect(() => {
    if (
      draft.selectionScope !== "all_matching" ||
      !draft.allMatchPreview ||
      incomingAllMatchPreviewLoading ||
      state.status === "idle" ||
      state.status === "submitting"
    ) {
      return;
    }
    const nextPredicate = draft.allMatchPredicate ?? null;
    const prev = lastAppliedAllMatchRef.current;
    if (
      isAllMatchPreviewLoading ||
      prev.preview !== draft.allMatchPreview ||
      prev.predicate !== nextPredicate
    ) {
      lastAppliedAllMatchRef.current = {
        preview: draft.allMatchPreview,
        predicate: nextPredicate,
      };
      dispatch({
        type: "all_match_preview_resolved",
        preview: draft.allMatchPreview,
        predicate: nextPredicate,
      });
    }
  }, [
    draft.selectionScope,
    draft.allMatchPreview,
    draft.allMatchPredicate,
    incomingAllMatchPreviewLoading,
    state.status,
    isAllMatchPreviewLoading,
  ]);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const submittingRef = useRef(false);
  const [cancelPending, setCancelPending] = useState(false);
  const [cancelError, setCancelError] = useState<string | null>(null);
  const [manifestOpen, setManifestOpen] = useState(false);
  const [s1SafePlan, setS1SafePlan] = useState<DesktopS1BurstSafePlanReport | null>(null);
  const [selectedTrackKey, setSelectedTrackKey] = useState<string | null>(null);
  const [groupByTrackSubdir, setGroupByTrackSubdir] = useState<boolean>(true);
  const [esdDetailsOpen, setEsdDetailsOpen] = useState<boolean>(false);
  const [asfEsdLookupEnabled, setAsfEsdLookupEnabled] = useState<boolean>(false);
  const [asfEsdLookupLoading, setAsfEsdLookupLoading] = useState<boolean>(false);
  const [asfEsdLookupError, setAsfEsdLookupError] = useState<string | null>(null);
  const [asfEsdLookupResult, setAsfEsdLookupResult] = useState<DesktopS1BurstEsdNeighborLookupResponse | null>(null);
  const [unfilteredAllMatchTracks, setUnfilteredAllMatchTracks] = useState<
    readonly DownloadAllMatchTrackSummary[]
  >(() =>
    draft.selectionScope === "all_matching" && draft.allMatchPreview?.track_summaries?.length
      ? draft.allMatchPreview.track_summaries
      : [],
  );
  const isAllMatchingScope =
    (state.status !== "idle" ? state.draft.selectionScope : draft.selectionScope) === "all_matching";
  const incomingAllMatchTracks = draft.allMatchPreview?.track_summaries;
  useEffect(() => {
    if (
      isAllMatchingScope &&
      selectedTrackKey === null &&
      Array.isArray(incomingAllMatchTracks) &&
      incomingAllMatchTracks.length > 0
    ) {
      setUnfilteredAllMatchTracks(incomingAllMatchTracks);
    }
  }, [isAllMatchingScope, selectedTrackKey, incomingAllMatchTracks]);
  const isBurstAcquisition = state.status !== "idle" && state.draft.acquisition.kind === "burst";
  const isHistoricalSuccessorDraft =
    state.status !== "idle" &&
    typeof state.draft.acquisition.frozenParameters.source_task_id === "string" &&
    state.draft.acquisition.frozenParameters.source_task_id.trim().length > 0;
  const showS1SafeReconstructToggle = isBurstAcquisition && !isHistoricalSuccessorDraft;
  const reconstructSafe =
    showS1SafeReconstructToggle &&
    state.draft.acquisition.frozenParameters.reconstruct_safe === true;

  const s1TrackGroups = useMemo<S1BurstTrackGroupSummary[]>(() => {
    if (!showS1SafeReconstructToggle) return [];
    const localGroups = summarizeS1BurstTracks(effSelectedScenes ?? []);
    if (isAllMatchingScope && unfilteredAllMatchTracks.length > 0) {
      const localByKey = new Map(localGroups.map((g) => [g.trackKey, g]));
      return unfilteredAllMatchTracks
        .map((entry): S1BurstTrackGroupSummary => {
          const passDirection = normalizeS1PassDirection(entry.pass_direction);
          const trackKey = `${entry.relative_orbit}|${passDirection}`;
          const local = localByKey.get(trackKey);
          return {
            trackKey,
            trackNumber: entry.relative_orbit,
            passDirection,
            subdirName: formatS1TrackSubdir(entry.relative_orbit, passDirection),
            burstCount: entry.count,
            predictedSafeCount: local?.predictedSafeCount ?? 0,
            productIds: local?.productIds ?? [],
            scenes: local?.scenes ?? [],
          };
        })
        .sort((a, b) => {
          if (b.burstCount !== a.burstCount) return b.burstCount - a.burstCount;
          if (a.trackNumber !== b.trackNumber) return a.trackNumber - b.trackNumber;
          return a.passDirection.localeCompare(b.passDirection);
        });
    }
    return localGroups;
  }, [showS1SafeReconstructToggle, isAllMatchingScope, unfilteredAllMatchTracks, effSelectedScenes]);
  const hasMixedTracks = showS1SafeReconstructToggle && s1TrackGroups.length >= 2;
  const activeTrackGroup = useMemo(
    () => (selectedTrackKey ? s1TrackGroups.find((g) => g.trackKey === selectedTrackKey) ?? null : null),
    [selectedTrackKey, s1TrackGroups],
  );
  const activeAllMatchPredicate = useMemo<BatchSelectionPredicate | null>(() => {
    if (!isAllMatchingScope || !activeTrackGroup || activeTrackGroup.trackNumber <= 0) return null;
    return {
      version: 1,
      relative_orbit: activeTrackGroup.trackNumber,
      ...(activeTrackGroup.passDirection === "ASCENDING"
        ? { orbit_direction: "ascending" as const }
        : activeTrackGroup.passDirection === "DESCENDING"
          ? { orbit_direction: "descending" as const }
          : {}),
    };
  }, [isAllMatchingScope, activeTrackGroup]);
  const activeDraftForDisplay = state.status !== "idle" ? state.draft : draft;
  const allMatchPreviewLoading =
    activeDraftForDisplay.selectionScope === "all_matching" &&
    (Boolean(activeDraftForDisplay.allMatchPreviewLoading) || incomingAllMatchPreviewLoading);
  const activeAllMatchPreview = activeDraftForDisplay.allMatchPreview ?? draft.allMatchPreview ?? null;
  const allMatchAuthoritativeBurstScenes = useMemo<SceneRow[]>(() => {
    if (!isAllMatchingScope || !activeAllMatchPreview?.s1_burst_items?.length) {
      return [];
    }
    const localById = new Map<string, SceneRow>();
    for (const scene of effSelectedScenes ?? []) {
      if (scene.product_key?.trim()) localById.set(scene.product_key.trim(), scene);
      if (scene.scene_id?.trim()) localById.set(scene.scene_id.trim(), scene);
    }
    const predicateOrbit =
      typeof activeAllMatchPredicate?.relative_orbit === "number"
        ? activeAllMatchPredicate.relative_orbit
        : null;
    const predicateDir = activeAllMatchPredicate?.orbit_direction
      ? normalizeS1PassDirection(activeAllMatchPredicate.orbit_direction)
      : null;
    return activeAllMatchPreview.s1_burst_items
      .filter((item) => {
        if (predicateOrbit !== null && item.relative_orbit !== predicateOrbit) {
          return false;
        }
        if (predicateDir) {
          const itemDir = normalizeS1PassDirection(item.pass_direction);
          if (itemDir !== predicateDir) {
            return false;
          }
        }
        return true;
      })
      .map((item) => {
        const existing = localById.get(item.item_id) ?? localById.get(item.scene_id);
        if (existing) {
          return existing;
        }
        return {
          scene_id: item.scene_id,
          product_key: item.item_id,
          product_id: item.scene_id,
          acquisition_datetime: item.acquisition_datetime ?? undefined,
          relative_orbit: item.relative_orbit ?? undefined,
          orbit_direction: item.pass_direction ?? undefined,
          polarization: item.polarization ?? undefined,
          platform: item.platform ?? undefined,
          ...(Array.isArray(item.bbox) && item.bbox.length === 4
            ? {
                footprint_bbox: {
                  west: item.bbox[0],
                  south: item.bbox[1],
                  east: item.bbox[2],
                  north: item.bbox[3],
                  crs: "EPSG:4326",
                },
              }
            : {}),
        } as SceneRow;
      });
  }, [isAllMatchingScope, activeAllMatchPreview, effSelectedScenes, activeAllMatchPredicate]);
  const activeSelectedScenes = useMemo(() => {
    if (isAllMatchingScope && allMatchAuthoritativeBurstScenes.length > 0) {
      return allMatchAuthoritativeBurstScenes;
    }
    return activeTrackGroup ? activeTrackGroup.scenes : effSelectedScenes;
  }, [isAllMatchingScope, allMatchAuthoritativeBurstScenes, activeTrackGroup, effSelectedScenes]);
  const activeSelectedProductIds = useMemo(() => {
    if (isAllMatchingScope && allMatchAuthoritativeBurstScenes.length > 0) {
      return allMatchAuthoritativeBurstScenes
        .map((s) => s.product_key || s.scene_id)
        .filter((id): id is string => Boolean(id));
    }
    return activeTrackGroup
      ? activeTrackGroup.productIds
      : (state.status !== "idle" ? state.draft.selectedProductIds : draft.selectedProductIds);
  }, [isAllMatchingScope, allMatchAuthoritativeBurstScenes, activeTrackGroup, state, draft.selectedProductIds]);
  const activeTrackCount = activeTrackGroup ? 1 : s1TrackGroups.length;
  const effectiveGroupByTrackSubdir = hasMixedTracks && activeTrackCount >= 2 && groupByTrackSubdir;

  const onGroupByTrackSubdirChangeRef = useRef(onGroupByTrackSubdirChange);
  onGroupByTrackSubdirChangeRef.current = onGroupByTrackSubdirChange;
  const onAllMatchPredicateChangeRef = useRef(onAllMatchPredicateChange);
  onAllMatchPredicateChangeRef.current = onAllMatchPredicateChange;
  const onPrecheckFilterChangeRef = useRef(onPrecheckFilterChange);
  onPrecheckFilterChangeRef.current = onPrecheckFilterChange;

  useEffect(() => {
    onGroupByTrackSubdirChangeRef.current?.(effectiveGroupByTrackSubdir);
  }, [effectiveGroupByTrackSubdir]);

  const activePrecheckSelectedIds =
    !isAllMatchingScope && activeTrackGroup ? activeTrackGroup.productIds : null;
  const trackFilterSig = JSON.stringify({
    isAllMatchingScope,
    selectedIds: activePrecheckSelectedIds,
    predicate: activeAllMatchPredicate,
  });
  const lastTrackFilterSigRef = useRef<string | null>(null);
  useEffect(() => {
    if (lastTrackFilterSigRef.current === null) {
      lastTrackFilterSigRef.current = trackFilterSig;
      return;
    }
    if (lastTrackFilterSigRef.current === trackFilterSig) {
      return;
    }
    lastTrackFilterSigRef.current = trackFilterSig;
    if (isAllMatchingScope) {
      onAllMatchPredicateChangeRef.current?.(activeAllMatchPredicate);
    }
    onPrecheckFilterChangeRef.current?.({
      selectedIds: activePrecheckSelectedIds,
      predicate: activeAllMatchPredicate,
    });
  }, [trackFilterSig, isAllMatchingScope, activePrecheckSelectedIds, activeAllMatchPredicate]);

  const s1EsdAutoCompletion = useMemo(
    () =>
      autoCompleteS1BurstSafeEsdNeighbors({
        reconstructSafe,
        selectedScenes: activeSelectedScenes,
        selectedProductIds: activeSelectedProductIds,
        candidateScenes: candidateScenes ?? [],
      }),
    [reconstructSafe, activeSelectedScenes, activeSelectedProductIds, candidateScenes],
  );
  const asfEsdNeighborScenes = useMemo(
    () =>
      reconstructSafe && asfEsdLookupEnabled && asfEsdLookupResult?.neighbors.length
        ? asfEsdLookupResult.neighbors.map(s1BurstEsdNeighborToSceneRow)
        : [],
    [reconstructSafe, asfEsdLookupEnabled, asfEsdLookupResult],
  );
  const effectiveScenesForModal = useMemo(() => {
    const base =
      reconstructSafe && s1EsdAutoCompletion.autoCompletedScenes.length > 0
        ? s1EsdAutoCompletion.effectiveScenes
        : (activeSelectedScenes ?? []);
    if (asfEsdNeighborScenes.length > 0) {
      return [...base, ...asfEsdNeighborScenes];
    }
    return base;
  }, [reconstructSafe, s1EsdAutoCompletion, activeSelectedScenes, asfEsdNeighborScenes]);
  const effectiveProductCount = useMemo(() => {
    const baseCount = activeTrackGroup
      ? activeTrackGroup.burstCount
      : activeDraftForDisplay.selectedProductCount;
    const localAutoCount =
      reconstructSafe && s1EsdAutoCompletion.autoCompletedProductIds.length > 0
        ? s1EsdAutoCompletion.autoCompletedProductIds.length
        : 0;
    const asfAutoCount = asfEsdNeighborScenes.length;
    return baseCount + localAutoCount + asfAutoCount;
  }, [
    activeTrackGroup,
    activeDraftForDisplay.selectedProductCount,
    reconstructSafe,
    s1EsdAutoCompletion.autoCompletedProductIds.length,
    asfEsdNeighborScenes.length,
  ]);

  const formatTrackLabel = (trackNumber: number, passDirection?: string | null): string => {
    if (!trackNumber || trackNumber <= 0) {
      return t("panels.downloadDestination.s1TrackUnknown");
    }
    const normalizedPass = normalizeS1PassDirection(passDirection);
    if (normalizedPass === "ASCENDING") {
      return t("panels.downloadDestination.s1TrackWithPassLabel", {
        track: trackNumber,
        pass: t("panels.downloadDestination.s1PassAscending"),
      });
    }
    if (normalizedPass === "DESCENDING") {
      return t("panels.downloadDestination.s1TrackWithPassLabel", {
        track: trackNumber,
        pass: t("panels.downloadDestination.s1PassDescending"),
      });
    }
    return t("panels.downloadDestination.s1TrackLabel", { track: trackNumber });
  };

  useEffect(() => {
    if (!reconstructSafe || !asfEsdLookupEnabled) {
      setAsfEsdLookupLoading(false);
      setAsfEsdLookupError(null);
      setAsfEsdLookupResult(null);
      return;
    }
    const anchors = buildS1BurstEsdAnchorsFromGroups(
      activeSelectedScenes ?? [],
      s1EsdAutoCompletion.unresolvedSingleBurstGroups,
    );
    if (anchors.length === 0) {
      setAsfEsdLookupLoading(false);
      setAsfEsdLookupError(null);
      setAsfEsdLookupResult(null);
      return;
    }
    let cancelled = false;
    setAsfEsdLookupLoading(true);
    setAsfEsdLookupError(null);
    const lookupFn = lookupS1BurstEsdNeighbors ?? lookupApplicationS1BurstEsdNeighbors;
    void lookupFn({ anchors })
      .then((res) => {
        if (cancelled) return;
        if ("ok" in res && res.ok === false) {
          setAsfEsdLookupError(res.error || res.code);
          setAsfEsdLookupResult(null);
        } else {
          setAsfEsdLookupError(null);
          setAsfEsdLookupResult(res as DesktopS1BurstEsdNeighborLookupResponse);
        }
      })
      .catch((err) => {
        if (cancelled) return;
        setAsfEsdLookupError(err instanceof Error ? err.message : String(err));
        setAsfEsdLookupResult(null);
      })
      .finally(() => {
        if (!cancelled) setAsfEsdLookupLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [
    reconstructSafe,
    asfEsdLookupEnabled,
    activeSelectedScenes,
    s1EsdAutoCompletion.unresolvedSingleBurstGroups,
    lookupS1BurstEsdNeighbors,
  ]);

  useEffect(() => {
    if (!showS1SafeReconstructToggle || !reconstructSafe) {
      setS1SafePlan(null);
      return;
    }
    let cancelled = false;
    const sceneById = new Map<string, SceneRow>();
    for (const scene of [...(candidateScenes ?? []), ...(effectiveScenesForModal ?? [])]) {
      const pk = scene.product_key?.trim();
      const sid = scene.scene_id?.trim();
      if (pk) sceneById.set(pk, scene);
      if (sid) sceneById.set(sid, scene);
    }
    const baseSelectedInputs =
      s1EsdAutoCompletion.effectiveProductIds.length > 0
        ? s1EsdAutoCompletion.effectiveProductIds.map((id) => {
            const scene = sceneById.get(id);
            return scene
              ? {
                  burst_id: scene.scene_id,
                  acquisition_date: scene.acquisition_datetime?.slice(0, 10) ?? null,
                  subswath: null,
                  polarization: scene.polarization ?? null,
                  relative_orbit: typeof scene.relative_orbit === "number" ? scene.relative_orbit : null,
                  platform: scene.platform ?? null,
                  pass_direction: scene.orbit_direction ?? null,
                }
              : { burst_id: id };
          })
        : (activeSelectedScenes ?? []).map((scene) => ({
            burst_id: scene.scene_id,
            acquisition_date: scene.acquisition_datetime?.slice(0, 10) ?? null,
            subswath: null,
            polarization: scene.polarization ?? null,
            relative_orbit: typeof scene.relative_orbit === "number" ? scene.relative_orbit : null,
            platform: scene.platform ?? null,
            pass_direction: scene.orbit_direction ?? null,
          }));
    const asfNeighborInputs = (
      reconstructSafe && asfEsdLookupEnabled && asfEsdLookupResult?.neighbors.length
        ? asfEsdLookupResult.neighbors
        : []
    ).map((item) => ({
      burst_id: item.product_id,
      acquisition_date: item.acquisition_date || item.acquisition_datetime?.slice(0, 10) || null,
      subswath: item.subswath || null,
      polarization: item.polarization || null,
      relative_orbit: item.relative_orbit,
      platform: item.platform ?? null,
      pass_direction: item.pass_direction || null,
    }));
    const selectedInputs = [...baseSelectedInputs, ...asfNeighborInputs];
    const candidateInputs = (candidateScenes ?? []).map((scene) => ({
      burst_id: scene.scene_id,
      acquisition_date: scene.acquisition_datetime?.slice(0, 10) ?? null,
      subswath: null,
      polarization: scene.polarization ?? null,
      relative_orbit: typeof scene.relative_orbit === "number" ? scene.relative_orbit : null,
      platform: scene.platform ?? null,
      pass_direction: scene.orbit_direction ?? null,
    }));
    const planFn = planS1BurstSafe ?? planApplicationS1BurstSafe;
    void planFn({
      selected_bursts: selectedInputs,
      ...(candidateInputs.length > 0 ? { candidate_batch_bursts: candidateInputs } : {}),
      source_batch_id: state.draft.sourceBatchId || null,
    })
      .then((report) => {
        if (!cancelled) setS1SafePlan(report);
      })
      .catch(() => {
        if (!cancelled) setS1SafePlan(null);
      });
    return () => {
      cancelled = true;
    };
  }, [
    showS1SafeReconstructToggle,
    reconstructSafe,
    effectiveScenesForModal,
    activeSelectedScenes,
    asfEsdNeighborScenes,
    s1EsdAutoCompletion.effectiveProductIds,
    candidateScenes,
    planS1BurstSafe,
    state.status === "idle" ? "" : state.draft.sourceBatchId,
  ]);

  const showSubmittingSpinner = useDelayedFlag(state.status === "submitting");
  const showPrecheckLoading = useDelayedFlag(Boolean(precheckLoading), 300);

  const completeExisting: ExistingDownloadFileState[] = useMemo(() => {
    if (precheckResult) {
      return precheckResult.complete_existing;
    }
    if (duplicateMatches && duplicateMatches.length > 0) {
      return duplicateMatches.map((m) => ({
        scene_id: m.scene_id,
        file_name: m.path.split(/[\\/]/).pop() || m.scene_id,
        path: m.path,
        actual_bytes: typeof m.size_bytes === "number" ? m.size_bytes : 0,
        expected_bytes: null,
      }));
    }
    return [];
  }, [precheckResult, duplicateMatches]);

  const corruptedOrIncomplete: ExistingDownloadFileProblem[] = useMemo(
    () => precheckResult?.corrupted_or_incomplete ?? [],
    [precheckResult],
  );

  // Unified delivery sheet controls (Item 3)
  const datasetFamily = useMemo(
    () => inferUnifiedDatasetFamily(draft, effActiveResourceId),
    [draft, effActiveResourceId],
  );
  const showSentinel1Companions = useMemo(
    () => isSentinel1CompanionEligible(draft, effActiveResourceId),
    [draft, effActiveResourceId],
  );
  const initialFreq = draft.acquisition.frozenParameters?.frequency === "B" ? "B" : "A";
  const initialPols = Array.isArray(draft.acquisition.frozenParameters?.polarizations)
    ? draft.acquisition.frozenParameters.polarizations.filter((p): p is string => typeof p === "string")
    : ["HH", "HV"];
  const [nisarFrequency, setNisarFrequency] = useState<"A" | "B">(initialFreq);
  const [nisarPolarizations, setNisarPolarizations] = useState<string[]>(
    initialPols.length > 0 ? initialPols : ["HH"],
  );
  const [unifiedDeliveryChoice, setUnifiedDeliveryChoice] = useState<"aoi_subset" | "full_archive">(
    draft.acquisition.kind === "nisar_subset" || Boolean(effAoiBbox || effAoiGeometry)
      ? "aoi_subset"
      : "full_archive",
  );
  const [sarIncludeDem, setSarIncludeDem] = useState(
    draft.acquisition.frozenParameters?.request_dem === true,
  );
  const [demConvertToWgs84, setDemConvertToWgs84] = useState(
    draft.acquisition.frozenParameters?.dem_convert_to_wgs84_ellipsoid !== false,
  );
  const [demExportSarscape, setDemExportSarscape] = useState(
    draft.acquisition.frozenParameters?.dem_export_sarscape !== false,
  );
  const [liveNisarPreflightStatus, setLiveNisarPreflightStatus] = useState<{
    checked: boolean;
    eligibleCount: number | null;
    availablePolarizations: string[];
  }>({ checked: false, eligibleCount: null, availablePolarizations: [] });

  useEffect(() => {
    if (datasetFamily !== "nisar" || unifiedDeliveryChoice !== "aoi_subset" || !effAoiGeometry) {
      return;
    }
    let cancelled = false;
    const itemIds = (effSelectedScenes?.map((s) => s.scene_id) ?? draft.selectedProductIds).filter(Boolean);
    if (itemIds.length === 0 || !draft.sourceBatchId) return;
    void preflightNisarSubsetBatchV2({
      source_batch_id: draft.sourceBatchId,
      source_item_ids: [...itemIds],
      expected_workbench_revision: draft.sourceBatchRevision,
      subset_draft_geometry: effAoiGeometry,
    })
      .then((res) => {
        if (cancelled || !res.ok) return;
        const matchingSel = res.preflight.common_selections.find((s) => s.frequency === nisarFrequency);
        setLiveNisarPreflightStatus({
          checked: true,
          eligibleCount: res.preflight.eligible_items.length,
          availablePolarizations: matchingSel?.polarizations ?? [],
        });
      })
      .catch(() => {
        // Fallback geometric calculation stays active when non-Tauri or batch preflight unavailable
      });
    return () => {
      cancelled = true;
    };
  }, [datasetFamily, unifiedDeliveryChoice, effAoiGeometry, effSelectedScenes, draft.selectedProductIds, draft.sourceBatchId, draft.sourceBatchRevision, nisarFrequency]);

  const [localDuplicatePolicy, setLocalDuplicatePolicy] = useState<"skip" | "overwrite">(duplicatePolicy ?? "skip");
  const resolvedDuplicatePolicy = duplicatePolicy ?? localDuplicatePolicy;
  const handleDuplicatePolicySelect = (policy: "skip" | "overwrite") => {
    setLocalDuplicatePolicy(policy);
    onDuplicatePolicyChange?.(policy);
  };

  const nisarSavings = useMemo(
    () =>
      estimateNisarSubsetBatch({
        scenes: effSelectedScenes,
        sceneCount: draft.selectedProductCount,
        aoiBbox: effAoiBbox,
        aoiGeometry: effAoiGeometry,
        polarizations: nisarPolarizations,
        availablePolarizations: liveNisarPreflightStatus.availablePolarizations,
        isFallbackEstimate: !liveNisarPreflightStatus.checked,
      }),
    [
      effSelectedScenes,
      draft.selectedProductCount,
      effAoiBbox,
      effAoiGeometry,
      nisarPolarizations,
      liveNisarPreflightStatus.availablePolarizations,
      liveNisarPreflightStatus.checked,
    ],
  );
  const nisarEstimateSummary = useMemo(
    () => formatNisarSubsetEstimateSummary(nisarSavings),
    [nisarSavings],
  );

  if (state.status === "idle") return null;
  const busy = state.status === "choosing_directory" || state.status === "submitting";
  const summary = acquisitionSummary(state.draft, t, effActiveResourceId);
  const landsatParameters = state.draft.acquisition.kind === "landsat"
    ? state.draft.acquisition.frozenParameters
    : null;
  const landsatDelivery = landsatParameters?.delivery_form;
  const landsatAssets = Array.isArray(landsatParameters?.available_assets)
    ? landsatParameters.available_assets.filter((asset): asset is DesktopLandsatAssetDetail => {
        if (!asset || typeof asset !== "object" || Array.isArray(asset)) return false;
        const record = asset as unknown as Record<string, unknown>;
        return typeof record.asset_key === "string"
          && typeof record.file_name === "string"
          && ["primary", "auxiliary", "metadata"].includes(String(record.role))
          && typeof record.size_bytes === "number"
          && Number.isSafeInteger(record.size_bytes)
          && record.size_bytes > 0;
      })
    : [];
  const landsatContentSelection = (["surface_reflectance", "surface_temperature", "custom"].includes(String(landsatParameters?.content_selection))
    ? landsatParameters?.content_selection
    : "all") as LandsatContentSelection;
  const landsatSelectedAssetKeys = Array.isArray(landsatParameters?.selected_asset_keys)
    ? landsatParameters.selected_asset_keys.filter((value): value is string => typeof value === "string")
    : [];
  const landsatSelectedAssetSet = new Set(landsatSelectedAssetKeys);
  const landsatSelectedSize = landsatSelectionSizeBytes(landsatAssets, landsatSelectedAssetKeys);
  const landsatProductFolder = typeof landsatParameters?.product_folder_name === "string"
    ? landsatParameters.product_folder_name.trim()
    : "";
  const landsatPartialSelection = landsatParameters !== null && landsatContentSelection !== "all";
  const landsatSelectionUnavailable = landsatParameters !== null
    && landsatParameters.delivery_form === "complete_asset_set"
    && landsatAssets.length > 0
    && landsatSelectedAssetKeys.length === 0;
  const landsatDeliveryUnavailable = landsatParameters !== null && (
    (landsatDelivery === "official_archive"
      ? landsatParameters.official_archive_available !== true
      : landsatParameters.complete_asset_set_available !== true)
    || landsatSelectionUnavailable
  );

  const sentinel2Parameters = state.draft.acquisition.kind === "sentinel2"
    ? state.draft.acquisition.frozenParameters
    : null;
  const sentinel2IsL1c = sentinel2Parameters?.product_level === "l1c";
  const sentinel2BandCatalog = sentinel2IsL1c ? SENTINEL2_L1C_BANDS : SENTINEL2_REFLECTANCE_BANDS;
  const sentinel2Delivery = sentinel2Parameters?.delivery_form === "analysis_bands"
    ? "analysis_bands"
    : "safe_archive";
  const sentinel2BandPreset = (["vegetation", "all_10m", "all_reflectance", "custom"].includes(
    String(sentinel2Parameters?.band_preset),
  ) ? sentinel2Parameters?.band_preset : "true_color") as Sentinel2BandPreset;
  const sentinel2SelectedBandKeys = Array.isArray(sentinel2Parameters?.selected_band_keys)
    ? sentinel2Parameters.selected_band_keys.filter(
        (value): value is string => typeof value === "string",
      )
    : [];
  const sentinel2SelectedBandSet = new Set(sentinel2SelectedBandKeys);
  const sentinel2DeliveryUnavailable = sentinel2Parameters !== null && (
    (sentinel2Delivery === "safe_archive"
      ? sentinel2Parameters.safe_archive_available !== true
      : sentinel2Parameters.analysis_bands_available !== true)
    || (sentinel2Delivery === "analysis_bands" && sentinel2SelectedBandKeys.length === 0)
  );

  const hlsParameters = state.draft.acquisition.kind === "hls"
    ? state.draft.acquisition.frozenParameters
    : null;
  const hlsProductVal: "L30" | "S30" = hlsParameters?.hls_product === "L30" ? "L30" : "S30";
  const hlsBandCatalog = hlsBandOptionsForProduct(hlsProductVal);
  const hlsBandPreset = (["false_color", "swir", "all_bands", "custom"].includes(
    String(hlsParameters?.band_preset),
  ) ? hlsParameters?.band_preset : "true_color") as HlsBandPreset;
  const hlsSelectedBandKeys = Array.isArray(hlsParameters?.selected_band_keys)
    ? hlsParameters.selected_band_keys.filter(
        (value): value is string => typeof value === "string",
      )
    : [];
  const hlsSelectedBandSet = new Set(hlsSelectedBandKeys);
  const hlsDeliveryUnavailable = hlsParameters !== null && hlsSelectedBandKeys.length === 0;

  const useUnifiedNisarSheet = state.draft.acquisition.kind === "nisar_subset" && Boolean(onConfirmNisarSubset);
  // Item 6: 光学非裁剪下载不再重复内嵌「按研究区裁剪」切换器；统一保留波段/交付形式挑选。
  void onConfirmOpticalDelivery;
  const useUnifiedOpticalSheet = false;

  async function handleChooseDirectory() {
    if (busy || state.status === "idle") return;
    const currentOutputRoot = state.outputRoot;
    dispatch({ type: "begin_directory_selection" });
    try {
      const outputRoot = await chooseDirectory(currentOutputRoot);
      if (outputRoot && isTemporarySystemDownloadPath(outputRoot)) {
        userEditedOutputRootRef.current = true;
        dispatch({ type: "directory_selection_cancelled" });
        dispatch({ type: "output_root_changed", outputRoot });
        return;
      }
      dispatch(outputRoot
        ? { type: "directory_selected", outputRoot }
        : { type: "directory_selection_cancelled" });
      if (outputRoot) {
        userEditedOutputRootRef.current = true;
        onOutputRootChange?.(outputRoot);
      }
    } catch (cause) {
      dispatch({
        type: "directory_selected",
        outputRoot: "",
      });
      void cause;
    }
  }

  const confirmDisabled =
    busy ||
    allMatchPreviewLoading ||
    (reconstructSafe && asfEsdLookupEnabled && asfEsdLookupLoading) ||
    !state.outputRoot.trim() ||
    landsatDeliveryUnavailable ||
    sentinel2DeliveryUnavailable ||
    hlsDeliveryUnavailable ||
    (useUnifiedNisarSheet && unifiedDeliveryChoice === "aoi_subset" && nisarPolarizations.length === 0);

  async function handleConfirm() {
    if (submittingRef.current || state.status !== "reviewing" || confirmDisabled) return;
    submittingRef.current = true;
    setCancelError(null); setCancelPending(false);
    const activeExtraEsdBursts =
      reconstructSafe && asfEsdLookupEnabled && asfEsdLookupResult?.neighbors.length
        ? asfEsdLookupResult.neighbors
        : [];
    const finalCompanionScenes = isBurstAcquisition
      ? resolveFinalCompanionBurstScenes({
          baseScenes: activeSelectedScenes ?? [],
          reconstructSafe,
          selectedProductIds: isAllMatchingScope
            ? undefined
            : (activeTrackGroup ? activeTrackGroup.productIds : activeSelectedProductIds),
          selectionScope: isAllMatchingScope ? "all_matching" : state.draft.selectionScope,
          allMatchPredicate: isAllMatchingScope ? activeAllMatchPredicate : null,
          autoCompletedScenes: reconstructSafe ? s1EsdAutoCompletion.autoCompletedScenes : [],
          extraS1EsdBursts: activeExtraEsdBursts,
        })
      : undefined;
    const confirmEvent = {
      type: "confirm" as const,
      ...(isAllMatchingScope
        ? (activeAllMatchPredicate ? { allMatchPredicate: activeAllMatchPredicate } : {})
        : (activeTrackGroup ? { filteredProductIds: activeTrackGroup.productIds } : {})),
      ...(effectiveGroupByTrackSubdir ? { groupByTrackSubdir: true } : {}),
      ...(activeExtraEsdBursts.length > 0 ? { extraS1EsdBursts: activeExtraEsdBursts } : {}),
      ...(reconstructSafe && s1EsdAutoCompletion.autoCompletedProductIds.length > 0
        ? {
            autoCompletedProductIds: s1EsdAutoCompletion.autoCompletedProductIds,
            autoCompletedScenes: s1EsdAutoCompletion.autoCompletedScenes,
          }
        : {}),
      ...(finalCompanionScenes && finalCompanionScenes.length > 0
        ? { finalCompanionScenes }
        : {}),
    };
    const submitting = downloadDestinationConfirmationReducer(state, confirmEvent);
    dispatch(confirmEvent);
    if (submitting.status !== "submitting") {
      submittingRef.current = false;
      return;
    }
    try {
      if (useUnifiedNisarSheet && unifiedDeliveryChoice === "aoi_subset" && onConfirmNisarSubset) {
        await onConfirmNisarSubset({
          frequency: nisarFrequency,
          polarizations: nisarPolarizations,
          outputDir: submitting.confirmedDraft.outputRoot,
        });
        if (onConfirmSarCompanions && showSentinel1Companions) {
          const includeOrbit = state.draft.acquisition.frozenParameters.download_orbit === true;
          const includeGacos = state.draft.acquisition.frozenParameters.request_gacos === true;
          await onConfirmSarCompanions({
            includeOrbit,
            includeGacos,
            includeDem: sarIncludeDem,
            demConvertToWgs84Ellipsoid: demConvertToWgs84,
            demExportSarscape,
            outputDir: submitting.confirmedDraft.outputRoot,
          });
        }
      } else {
        await onConfirm(
          submitting.confirmedDraft,
          showSentinel1Companions
            ? {
                includeDem: sarIncludeDem,
                demConvertToWgs84Ellipsoid: demConvertToWgs84,
                demExportSarscape,
              }
            : undefined,
        );
        if (onConfirmSarCompanions && showSentinel1Companions && !deferCompanionsToOnConfirm) {
          const includeOrbit = state.draft.acquisition.frozenParameters.download_orbit === true;
          const includeGacos = state.draft.acquisition.frozenParameters.request_gacos === true;
          await onConfirmSarCompanions({
            includeOrbit,
            includeGacos,
            includeDem: sarIncludeDem,
            demConvertToWgs84Ellipsoid: demConvertToWgs84,
            demExportSarscape,
            outputDir: submitting.confirmedDraft.outputRoot,
            ...(finalCompanionScenes && finalCompanionScenes.length > 0
              ? { scenes: finalCompanionScenes }
              : {}),
            ...(reconstructSafe ? { envelopeScenes: true } : {}),
          });
        }
      }
      dispatch({ type: "submission_succeeded" });
    } catch (cause) {
      dispatch({
        type: "submission_failed",
        message: cause instanceof Error ? cause.message : String(cause),
      });
    } finally {
      submittingRef.current = false;
      setCancelPending(false);
    }
  }

  async function cancelPreparation() {
    if (state.status !== "submitting" || !onCancelPreparation || cancelPending) return;
    setCancelPending(true); setCancelError(null);
    try { await onCancelPreparation(); }
    catch { setCancelError(t("panels.downloadDestination.cancelUnconfirmed")); setCancelPending(false); }
    // Only the original submission response decides whether creation or cancellation won.
  }

  function handleKeyDown(event: React.KeyboardEvent<HTMLDivElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      if (!busy) {
        onCancel();
      }
      return;
    }
    if (event.key === "Enter") {
      if (event.nativeEvent?.isComposing || event.keyCode === 229) {
        return;
      }
      const target = event.target as HTMLElement | null;
      const tag = target?.tagName?.toLowerCase();
      const interactiveControl =
        tag === "button" ||
        tag === "a" ||
        tag === "textarea" ||
        tag === "select" ||
        Boolean(target?.closest?.('[role="button"]'));
      if (!interactiveControl && !confirmDisabled && state.status === "reviewing") {
        event.preventDefault();
        void handleConfirm();
      }
      return;
    }
    if (event.key !== "Tab") return;
    const focusable = Array.from(
      dialogRef.current?.querySelectorAll<HTMLElement>(
        'button:not([disabled]), input:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ) ?? [],
    );
    if (focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  }

  return (
    <ModalOverlay closeOnBackdropClick={false} onClose={onCancel} className="z-[1700]">
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="download-destination-title"
        className="flex max-h-[88vh] w-full max-w-[680px] flex-col overflow-hidden rounded-sp-modal border border-sp-line bg-sp-surface text-sp-text shadow-modal"
        onKeyDown={handleKeyDown}
      >
        <div className="shrink-0 border-b border-sp-line px-5 py-4">
          <h2 id="download-destination-title" className="text-base font-semibold text-sp-text">
            {t("panels.downloadDestination.title")}
          </h2>
          <p className="mt-1 text-xs text-sp-text-secondary">
            {t("panels.downloadDestination.description")}
          </p>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto sp-scroll-gutter px-5 py-4">
          <div className="grid gap-1.5 rounded-sp-md border border-sp-line bg-sp-surface-muted/60 px-3.5 py-2.5 text-xs sm:grid-cols-2">
          <div><span className="text-muted-foreground">{t("panels.downloadDestination.product")}</span>{summary.label}</div>
          <div><span className="text-muted-foreground">{t("panels.downloadDestination.content")}</span>{t("panels.downloadDestination.productCount", { products: effectiveProductCount })}</div>
          {summary.details.map((detail) => <div key={detail}>{detail}</div>)}
          <div>
            <span className="text-muted-foreground">{t("panels.downloadDestination.layout")}</span>
            <span
              data-testid="confirm-summary-layout"
              title={
                effectiveGroupByTrackSubdir
                  ? t("panels.downloadDestination.layoutSplitByTrackTitle")
                  : draft.layout === "direct"
                    ? t("panels.downloadDestination.layoutDirectTitle")
                    : draft.layout === "sar_dataset_processing"
                      ? t("panels.downloadDestination.layoutStructuredTitle")
                      : undefined
              }
            >
              {effectiveGroupByTrackSubdir
                ? t("panels.downloadDestination.layoutSplitByTrackLabel")
                : draft.layout === "direct"
                  ? t("panels.downloadDestination.layoutDirectLabel")
                  : draft.layout === "sar_dataset_processing"
                    ? t("panels.downloadDestination.layoutStructuredLabel")
                    : draft.layout}
            </span>
          </div>
          <div><span className="text-muted-foreground">{t("panels.downloadDestination.concurrency")}</span>{draft.concurrency}</div>
          {activeDraftForDisplay.selectionScope === "all_matching" && (allMatchPreviewLoading || activeAllMatchPreview) && (
            <div data-testid="all-match-confirmation-summary" className="space-y-1 border-t border-border/60 pt-2 text-xs sm:col-span-2">
              {allMatchPreviewLoading && !activeAllMatchPreview ? (
                <div data-testid="all-match-preview-loading" className="flex items-center gap-2 text-sp-text-secondary">
                  <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />
                  <span>{t("panels.downloadDestination.precheckScanning")}</span>
                </div>
              ) : activeAllMatchPreview ? (
                <>
                  <div className="font-medium text-foreground">
                    {t("panels.downloadDestination.allMatchScopeNotice", {
                      matched: activeAllMatchPreview.matched_count,
                      admissible: activeAllMatchPreview.admissible_count,
                    })}
                  </div>
                  <div className="text-muted-foreground">
                    {t("panels.downloadDestination.allMatchAccountingDetail", {
                      admissible: activeAllMatchPreview.admissible_count,
                      skipped: activeAllMatchPreview.skipped_active_count,
                      rejected: activeAllMatchPreview.rejected_count,
                    })}
                  </div>
                  <div className="text-muted-foreground">
                    <span>{t("panels.downloadDestination.allMatchEstimatedSize")}</span>
                    <span className="font-mono text-foreground">
                      {activeAllMatchPreview.known_bytes > 0 && activeAllMatchPreview.unknown_size_count === 0
                        ? formatByteSize(activeAllMatchPreview.known_bytes)
                        : activeAllMatchPreview.known_bytes > 0
                        ? t("panels.downloadDestination.allMatchKnownSizeWithUnknown", {
                            knownSize: formatByteSize(activeAllMatchPreview.known_bytes),
                            unknownCount: activeAllMatchPreview.unknown_size_count,
                          })
                        : t("panels.downloadDestination.allMatchSizeUnknown", {
                            unknownCount: activeAllMatchPreview.unknown_size_count || activeAllMatchPreview.admissible_count,
                          })}
                    </span>
                  </div>
                </>
              ) : null}
            </div>
          )}
        </div>

        <div className="mt-4 space-y-1.5">
          <div className="flex items-center justify-between gap-2">
            <label htmlFor="download-destination-output" className="text-sm font-medium">{t("panels.downloadDestination.destination")}</label>
            {shouldShowResetToDefaultDir(state.outputRoot, defaultOutputRoot) && defaultOutputRoot && (
              <button
                type="button"
                data-testid="reset-default-download-dir"
                disabled={busy}
                title={t("panels.downloadDestination.resetToDefaultTitle", { path: defaultOutputRoot.trim() })}
                onClick={() => {
                  const next = defaultOutputRoot.trim();
                  userEditedOutputRootRef.current = true;
                  dispatch({ type: "output_root_changed", outputRoot: next });
                  onOutputRootChange?.(next);
                }}
                className="text-xs text-sp-text-secondary hover:text-sp-text underline-offset-2 hover:underline disabled:opacity-50 cursor-pointer"
              >
                {t("panels.downloadDestination.resetToDefault")}
              </button>
            )}
          </div>
          <div className="grid grid-cols-[minmax(0,1fr)_auto] gap-2">
            <Input
              id="download-destination-output"
              value={state.outputRoot}
              onChange={(event) => {
                const next = event.target.value;
                userEditedOutputRootRef.current = true;
                dispatch({ type: "output_root_changed", outputRoot: next });
                onOutputRootChange?.(next);
              }}
              placeholder={t("panels.downloadDestination.outputRootPlaceholder")}
              disabled={busy}
              title={state.outputRoot}
              className="font-mono text-xs"
            />
            <Button type="button" variant="outline" disabled={busy} onClick={() => void handleChooseDirectory()}>
              {state.status === "choosing_directory"
                ? <Loader2 className="h-4 w-4 animate-spin" />
                : <FolderOpen className="h-4 w-4" />}
              {t("panels.downloadDestination.chooseDirectory")}
            </Button>
          </div>
        </div>

        {landsatProductFolder && (
          <p className="mt-1 text-xs text-muted-foreground break-all">
            {t("panels.downloadDestination.productFolder", { path: `${state.outputRoot.replace(/[\\/]+$/, "")}/${landsatProductFolder}` })}
          </p>
        )}

        {effectiveScenesForModal && effectiveScenesForModal.length > 0 && (
          <div className="mt-4 rounded-sp-md border border-sp-line bg-sp-surface-muted/40">
            <button
              type="button"
              data-testid="toggle-scene-manifest"
              onClick={() => setManifestOpen((prev) => !prev)}
              className="flex w-full items-center justify-between px-3 py-2 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
            >
              <span className="inline-flex items-center gap-1.5">
                {manifestOpen ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
                {t("panels.downloadDestination.selectedScenesManifest", { count: effectiveScenesForModal.length })}
              </span>
              <span className="text-sp-text-muted">{manifestOpen ? t("panels.downloadDestination.collapseDetails") : t("panels.downloadDestination.expandDetails")}</span>
            </button>
            {manifestOpen && (
              <div className="max-h-40 divide-y divide-sp-line overflow-y-auto border-t border-sp-line px-3 py-1.5 text-xs">
                {effectiveScenesForModal.map((scene) => {
                  const displayName = formatHumanSceneLabel(scene);
                  return (
                    <div key={scene.scene_id} className="flex items-center justify-between gap-2 py-1">
                      <span className="truncate font-mono text-sp-text" title={displayName}>
                        {displayName}
                      </span>
                      <span className="shrink-0 text-sp-text-muted tabular-nums">
                        {(scene.acquisition_datetime || "").slice(0, 10)}
                        {typeof scene.file_size_remote === "number" && scene.file_size_remote > 0
                          ? ` · ${formatByteSize(scene.file_size_remote)}`
                          : ""}
                      </span>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}

        <CollapsiblePanel open={showPrecheckLoading} duration="fast">
          <div
            data-testid="download-precheck-loading"
            className="mt-4 flex items-center gap-2 rounded-sp-md border border-sp-line bg-sp-surface-muted/50 px-3 py-2 text-xs text-sp-text-secondary"
          >
            <Loader2 className="h-3.5 w-3.5 animate-spin shrink-0" />
            <span>{t("panels.downloadDestination.precheckScanning")}</span>
          </div>
        </CollapsiblePanel>

        <CollapsiblePanel open={completeExisting.length > 0} duration="fast">
          <div
            data-testid="download-duplicate-policy"
            className="mt-4 space-y-2.5 rounded-sp-md border border-sp-line bg-sp-card p-3 text-xs"
          >
            <div className="flex items-center gap-2 font-semibold text-sp-text">
              <span className="h-2 w-2 shrink-0 rounded-full bg-sp-sem-emerald-dot" aria-hidden="true" />
              <span>
                {t("panels.downloadDestination.existingCompleteTitle", {
                  count: completeExisting.length,
                })}
              </span>
            </div>
            <div className="max-h-28 space-y-1 overflow-y-auto text-sp-text-muted">
              {completeExisting.map((item) => (
                <div key={`${item.scene_id}:${item.path}`} className="flex items-center justify-between gap-2 font-mono">
                  <span className="min-w-0 truncate text-sp-text-secondary" title={item.path}>
                    {precheckLabel(item)}
                  </span>
                  {item.actual_bytes > 0 && (
                    <span className="shrink-0 tabular-nums text-sp-text-muted">
                      {formatByteSize(item.actual_bytes)}
                    </span>
                  )}
                </div>
              ))}
            </div>
            <div className="flex flex-wrap items-center gap-4 border-t border-sp-line pt-2">
              <label className="inline-flex items-center gap-2 cursor-pointer py-0.5 text-sp-text">
                <input
                  type="radio"
                  name="download-duplicate-policy"
                  value="skip"
                  className={RADIO_INPUT_CLASS}
                  checked={resolvedDuplicatePolicy === "skip"}
                  disabled={busy}
                  onChange={() => handleDuplicatePolicySelect("skip")}
                />
                <span>{t("panels.downloadDestination.existingCompleteSkip")}</span>
              </label>
              <label className="inline-flex items-center gap-2 cursor-pointer py-0.5 text-sp-text">
                <input
                  type="radio"
                  name="download-duplicate-policy"
                  value="overwrite"
                  className={RADIO_INPUT_CLASS}
                  checked={resolvedDuplicatePolicy === "overwrite"}
                  disabled={busy}
                  onChange={() => handleDuplicatePolicySelect("overwrite")}
                />
                <span>{t("panels.downloadDestination.existingDuplicateOverwrite")}</span>
              </label>
            </div>
          </div>
        </CollapsiblePanel>

        <CollapsiblePanel open={corruptedOrIncomplete.length > 0} duration="fast">
          <div
            data-testid="download-corrupted-precheck"
            className="mt-3 space-y-2 rounded-sp-md border border-sp-line bg-sp-card p-3 text-xs"
          >
            <div className="flex items-center gap-2 font-semibold text-sp-text">
              <span className="h-2 w-2 shrink-0 rounded-full bg-sp-sem-amber-dot" aria-hidden="true" />
              <span>
                {t("panels.downloadDestination.corruptedPrecheckTitle", {
                  count: corruptedOrIncomplete.length,
                })}
              </span>
            </div>
            <div className="text-sp-text-muted">
              {t("panels.downloadDestination.corruptedPrecheckNote")}
            </div>
            <div className="max-h-28 space-y-1 overflow-y-auto text-sp-text-muted">
              {corruptedOrIncomplete.map((prob) => (
                <div key={`${prob.scene_id}:${prob.path}:${prob.reason_code}`} className="flex items-center justify-between gap-2 font-mono">
                  <span className="min-w-0 truncate text-sp-text-secondary" title={prob.path}>
                    {precheckLabel(prob)}
                  </span>
                  <span className="flex shrink-0 items-center gap-2 font-sans">
                    <span className="rounded-sp-sm border border-sp-danger-text/20 bg-sp-danger-bg px-1.5 py-0.5 text-[11px] font-medium text-sp-danger-text">
                      {t(`panels.downloadDestination.problemReason.${prob.reason_code}` as MessageKey)}
                    </span>
                    <span className="font-mono tabular-nums text-sp-text-muted">
                      {formatByteSize(prob.actual_bytes)}
                    </span>
                  </span>
                </div>
              ))}
            </div>
          </div>
        </CollapsiblePanel>

        {useUnifiedNisarSheet && (
          <div className="mt-4 space-y-3 border-t border-sp-line pt-3.5">
            <fieldset className="space-y-2 border-0 p-0 text-sm">
              <legend className="mb-1.5 text-xs font-semibold text-sp-text">{t("panels.downloadDestination.deliveryModeLegend")}</legend>
              <label className="flex items-start gap-2 cursor-pointer">
                <input
                  type="radio"
                  name="unified-delivery-mode"
                  value="aoi_subset"
                  className={RADIO_INPUT_CLASS}
                  checked={unifiedDeliveryChoice === "aoi_subset"}
                  disabled={busy}
                  onChange={() => setUnifiedDeliveryChoice("aoi_subset")}
                />
                <span>
                  <span className="block font-medium">{t("panels.downloadDestination.aoiSubsetTitle")}</span>
                  <span className="block text-xs text-muted-foreground">
                    {datasetFamily === "nisar"
                      ? t("panels.downloadDestination.aoiSubsetNisarDesc")
                      : t("panels.downloadDestination.aoiSubsetCogDesc")}
                  </span>
                </span>
              </label>
              <label className="flex items-start gap-2 cursor-pointer">
                <input
                  type="radio"
                  name="unified-delivery-mode"
                  value="full_archive"
                  className={RADIO_INPUT_CLASS}
                  checked={unifiedDeliveryChoice === "full_archive"}
                  disabled={busy}
                  onChange={() => setUnifiedDeliveryChoice("full_archive")}
                />
                <span>
                  <span className="block font-medium">{t("panels.downloadDestination.fullArchiveTitle")}</span>
                  <span className="block text-xs text-muted-foreground">
                    {datasetFamily === "nisar"
                      ? t("panels.downloadDestination.fullArchiveNisarDesc")
                      : t("panels.downloadDestination.fullArchiveOpticalDesc")}
                  </span>
                </span>
              </label>
            </fieldset>

            {useUnifiedNisarSheet && unifiedDeliveryChoice === "aoi_subset" && (
              <div className="space-y-3 rounded-sp-md border border-sp-line bg-sp-surface-muted/50 p-3 text-xs">
                <div className="flex flex-wrap items-center gap-4">
                  <span className="font-medium text-sp-text">{t("panels.downloadDestination.frequencyLabel")}</span>
                  {(["A", "B"] as const).map((freq) => (
                    <label key={freq} className="inline-flex items-center gap-1.5 cursor-pointer">
                      <input
                        type="radio"
                        name="nisar-frequency"
                        value={freq}
                        className={RADIO_INPUT_CLASS}
                        checked={nisarFrequency === freq}
                        disabled={busy}
                        onChange={() => setNisarFrequency(freq)}
                      />
                      <span className="font-mono font-medium">Frequency {freq}</span>
                    </label>
                  ))}
                </div>
                <div className="flex flex-wrap items-center gap-3">
                  <span className="font-medium text-sp-text">{t("panels.downloadDestination.polarizationLabel")}</span>
                  {NISAR_POL_OPTIONS.map((pol) => {
                    const checked = nisarPolarizations.includes(pol);
                    return (
                      <label key={pol} className="group inline-flex items-center gap-2 cursor-pointer py-0.5">
                        <Checkbox
                          checked={checked}
                          disabled={busy}
                          onChange={() => {
                            setNisarPolarizations((prev) =>
                              checked ? prev.filter((p) => p !== pol) : [...prev, pol],
                            );
                          }}
                        />
                        <span className="font-mono">{pol}</span>
                      </label>
                    );
                  })}
                </div>
                <div
                  data-testid="nisar-range-v2-preflight"
                  className="space-y-2 rounded-sp-sm border border-sp-line bg-sp-surface p-2"
                >
                  <div className="grid grid-cols-3 gap-2">
                    <div>
                      <span className="block text-sp-text-muted">{t("panels.downloadDestination.nisarRawEstimate")}</span>
                      <span className="font-mono font-medium text-sp-text">
                        {formatByteSize(nisarSavings.rawBytes)}
                      </span>
                    </div>
                    <div>
                      <span className="block text-sp-text-muted">{t("panels.downloadDestination.nisarSubsetEstimate")}</span>
                      <span className="font-mono font-semibold text-sp-text">
                        {formatByteSize(nisarSavings.estimatedSubsetBytes)}
                      </span>
                    </div>
                    <div>
                      <span className="block text-sp-text-muted">{t("panels.downloadDestination.nisarSavingsEstimate")}</span>
                      <span className="font-mono font-semibold text-sp-accent">
                        {nisarSavings.savingsPercent}% ({formatByteSize(nisarSavings.savedBytes)})
                      </span>
                    </div>
                  </div>
                  <div
                    data-testid="nisar-subset-estimate-summary"
                    className="border-t border-sp-line/60 pt-1.5 text-[12px] text-sp-text-secondary"
                  >
                    {nisarEstimateSummary}
                  </div>
                </div>
              </div>
            )}
          </div>
        )}

        {showS1SafeReconstructToggle && (
          <div
            data-testid="confirm-s1-safe-section"
            className="mt-4 space-y-2.5 text-sm border-t border-sp-line pt-3"
          >
            {hasMixedTracks && (
              <div
                data-testid="confirm-s1-mixed-track-warning"
                data-state={activeTrackGroup ? "resolved" : "warning"}
                className={
                  activeTrackGroup
                    ? "rounded-sp-sm border border-sp-accent/30 bg-sp-accent/10 px-3 py-2.5 text-xs space-y-2"
                    : "rounded-sp-sm border border-sp-warning-line/70 bg-sp-warning-surface/60 px-3 py-2.5 text-xs space-y-2"
                }
              >
                <div
                  className={
                    activeTrackGroup
                      ? "flex items-start gap-2 text-sp-text font-medium"
                      : "flex items-start gap-2 text-sp-warning-text font-medium"
                  }
                >
                  {activeTrackGroup ? (
                    <CheckCircle2
                      data-testid="confirm-s1-mixed-track-resolved-icon"
                      className="mt-0.5 h-3.5 w-3.5 shrink-0 text-sp-accent"
                    />
                  ) : (
                    <AlertTriangle
                      data-testid="confirm-s1-mixed-track-warning-icon"
                      className="mt-0.5 h-3.5 w-3.5 shrink-0"
                    />
                  )}
                  <span>
                    {activeTrackGroup
                      ? t("panels.downloadDestination.s1MixedTrackResolvedTitle", {
                          count: s1TrackGroups.length,
                          trackLabel: formatTrackLabel(
                            activeTrackGroup.trackNumber,
                            activeTrackGroup.passDirection,
                          ),
                          sceneCount: activeTrackGroup.burstCount,
                        })
                      : t("panels.downloadDestination.s1MixedTrackWarningTitle", {
                          trackCount: s1TrackGroups.length,
                        })}
                  </span>
                </div>
                <div className="flex flex-wrap gap-x-3 gap-y-1 text-sp-text-secondary pl-5">
                  {s1TrackGroups.map((group) => (
                    <span key={group.trackKey}>
                      {t("panels.downloadDestination.s1MixedTrackItemSummary", {
                        trackLabel: formatTrackLabel(group.trackNumber, group.passDirection),
                        burstCount: group.burstCount,
                        safeCount: group.predictedSafeCount,
                      })}
                    </span>
                  ))}
                </div>
                <div
                  data-testid="confirm-s1-track-filter-pills"
                  className="flex flex-wrap items-center gap-1.5 pl-5"
                >
                  <button
                    type="button"
                    data-testid="confirm-s1-track-filter-all"
                    disabled={busy}
                    onClick={() => {
                      setSelectedTrackKey(null);
                      setAsfEsdLookupResult(null);
                      setAsfEsdLookupError(null);
                    }}
                    className={`rounded-full border px-2.5 py-0.5 text-[11px] font-medium transition-colors cursor-pointer ${
                      selectedTrackKey === null
                        ? "border-sp-accent bg-sp-accent text-white"
                        : "border-sp-line bg-sp-surface text-sp-text hover:bg-sp-surface-muted"
                    }`}
                  >
                    {t("panels.downloadDestination.s1TrackFilterAll", {
                      trackCount: s1TrackGroups.length,
                      burstCount: effSelectedScenes?.length ?? activeDraftForDisplay.selectedProductCount,
                    })}
                  </button>
                  {s1TrackGroups.map((group) => {
                    const active = selectedTrackKey === group.trackKey;
                    return (
                      <button
                        key={group.trackKey}
                        type="button"
                        data-testid={`confirm-s1-track-filter-${group.subdirName}`}
                        disabled={busy}
                        onClick={() => {
                          setSelectedTrackKey(group.trackKey);
                          setAsfEsdLookupResult(null);
                          setAsfEsdLookupError(null);
                        }}
                        className={`rounded-full border px-2.5 py-0.5 text-[11px] font-medium transition-colors cursor-pointer ${
                          active
                            ? "border-sp-accent bg-sp-accent text-white"
                            : "border-sp-line bg-sp-surface text-sp-text hover:bg-sp-surface-muted"
                        }`}
                      >
                        {t("panels.downloadDestination.s1TrackFilterOnly", {
                          trackLabel: formatTrackLabel(group.trackNumber, group.passDirection),
                          burstCount: group.burstCount,
                        })}
                      </button>
                    );
                  })}
                </div>
                {activeTrackCount >= 2 && (
                  <div
                    data-testid="confirm-s1-track-subdir-section"
                    className="space-y-1 border-t border-sp-warning-line/40 pt-2 pl-5"
                  >
                    <label className="group flex w-full items-center gap-2 cursor-pointer">
                      <Checkbox
                        data-testid="confirm-checkbox-s1-group-by-track-subdir"
                        checked={groupByTrackSubdir}
                        disabled={busy}
                        onChange={(event) => {
                          setGroupByTrackSubdir(event.target.checked);
                        }}
                      />
                      <span className="font-medium text-sp-text">
                        {t("panels.downloadDestination.s1GroupByTrackSubdirLabel", {
                          examples: s1TrackGroups
                            .slice(0, 3)
                            .map((g) => `${g.subdirName}/`)
                            .join(", "),
                        })}
                      </span>
                    </label>
                    {effectiveGroupByTrackSubdir && (
                      <div
                        data-testid="confirm-s1-track-subdir-preview"
                        className="pl-6 font-mono text-[11px] text-sp-text-secondary break-all"
                      >
                        {t("panels.downloadDestination.s1GroupByTrackSubdirPreview", {
                          paths: s1TrackGroups
                            .slice(0, 3)
                            .map((g) => joinPreviewSubdirPath(state.outputRoot, g.subdirName))
                            .join(", "),
                        })}
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}
            <label className="group flex w-full items-center gap-2.5 cursor-pointer py-0.5">
              <Checkbox
                data-testid="confirm-checkbox-s1-reconstruct-safe"
                checked={reconstructSafe}
                disabled={busy}
                onChange={(event) => {
                  dispatch({ type: "s1_reconstruct_safe_changed", enabled: event.target.checked });
                }}
              />
              <span className="font-medium text-sp-text">
                {t("panels.downloadDestination.s1SafeReconstructLabel")}
              </span>
            </label>
            {reconstructSafe && (
              <div className="ml-6 space-y-2 border-l border-sp-line pl-3 text-xs">
                <div
                  data-testid="confirm-s1-safe-paired-lock"
                  className="text-sp-text-secondary font-medium"
                >
                  {t("panels.downloadDestination.s1SafePairedPolicyLocked")}
                </div>
                {s1SafePlan && s1SafePlan.predicted_safe_count > 0 && (
                  <div
                    data-testid="confirm-s1-safe-plan-summary"
                    className="text-sp-text-secondary"
                  >
                    {t("panels.downloadDestination.s1SafePlanSummary", {
                      safeCount: s1SafePlan.predicted_safe_count,
                      burstCount: s1SafePlan.selected_burst_count,
                      subswaths: s1SafePlan.subswaths.join("/") || "IW",
                      polarizations: s1SafePlan.polarizations.join("/") || "VV",
                    })}
                  </div>
                )}
                {s1EsdAutoCompletion.autoCompletedGroups.length > 0 && (
                  <div
                    data-testid="confirm-s1-safe-esd-auto-completed"
                    className="rounded-sp-sm border border-sp-accent/30 bg-sp-accent/10 px-2.5 py-2 text-sp-text space-y-1"
                  >
                    <div className="font-semibold text-sp-accent">
                      {t("panels.downloadDestination.s1SafeEsdAutoCompletedTitle")}
                    </div>
                    {s1EsdAutoCompletion.autoCompletedGroups.map((group) => (
                      <div
                        key={`${group.group_key}:${group.subswath}:${group.polarization}`}
                        className="text-sp-text-secondary"
                      >
                        {t("panels.downloadDestination.s1SafeEsdAutoCompletedItem", {
                          date: group.acquisition_date,
                          subswath: group.subswath,
                          pol: group.polarization,
                          count: group.added_burst_ids.length,
                          ids: group.added_burst_ids.join(", "),
                        })}
                      </div>
                    ))}
                  </div>
                )}
                {s1EsdAutoCompletion.unresolvedSingleBurstGroups.length > 0 && (() => {
                  const unresolvedGroups = s1EsdAutoCompletion.unresolvedSingleBurstGroups;
                  const unresolvedSubswathCount = new Set(
                    unresolvedGroups.map((g) => `${g.subswath}:${g.polarization}`),
                  ).size;
                  const asfDirectionsText = asfEsdLookupResult
                    ? asfEsdLookupResult.stacks
                        .filter((s) => s.covered_dates > 0)
                        .map((s) => {
                          const ids = s.chosen_neighbor_burst_ids.slice(0, 3).join(",");
                          return ids ? `${s.chosen_direction} (${ids})` : s.chosen_direction;
                        })
                        .join(", ") || "+1"
                    : "";
                  const asfSizeSuffix =
                    asfEsdLookupResult && asfEsdLookupResult.estimated_added_bytes > 0
                      ? t("panels.downloadDestination.s1SafeEsdAsfLookupSizeSuffix", {
                          size: formatByteSize(asfEsdLookupResult.estimated_added_bytes),
                        })
                      : "";
                  return (
                    <div
                      data-testid="confirm-s1-safe-esd-unavailable"
                      className="rounded-sp-sm border border-sp-line bg-sp-surface-muted/70 px-2.5 py-2 text-sp-text-secondary space-y-1.5"
                    >
                      <div data-testid="confirm-s1-safe-esd-single-burst-summary">
                        {t("panels.downloadDestination.s1SafeEsdSingleBurstSummary", {
                          count: unresolvedGroups.length,
                          subswathCount: unresolvedSubswathCount,
                        })}
                      </div>
                      <div>
                        <button
                          type="button"
                          data-testid="confirm-s1-safe-esd-details-toggle"
                          onClick={() => setEsdDetailsOpen((prev) => !prev)}
                          className="inline-flex items-center gap-1 text-[11px] font-medium text-sp-accent hover:underline cursor-pointer"
                        >
                          {esdDetailsOpen ? (
                            <ChevronDown className="h-3 w-3" />
                          ) : (
                            <ChevronRight className="h-3 w-3" />
                          )}
                          <span>
                            {esdDetailsOpen
                              ? t("panels.downloadDestination.s1SafeEsdDetailsToggleHide")
                              : t("panels.downloadDestination.s1SafeEsdDetailsToggleShow", {
                                  count: unresolvedGroups.length,
                                })}
                          </span>
                        </button>
                        {esdDetailsOpen && (
                          <div
                            data-testid="confirm-s1-safe-esd-details-list"
                            className="mt-1 max-h-32 overflow-y-auto space-y-0.5 border-l border-sp-line pl-2 text-[11px]"
                          >
                            {unresolvedGroups.map((group) => (
                              <div key={`${group.group_key}:${group.subswath}:${group.polarization}`}>
                                {t("panels.downloadDestination.s1SafeEsdWarningItem", {
                                  date: group.acquisition_date,
                                  subswath: group.subswath,
                                  pol: group.polarization,
                                  count: group.burst_count,
                                })}
                              </div>
                            ))}
                          </div>
                        )}
                      </div>
                      <div className="border-t border-sp-line/60 pt-1.5 space-y-1">
                        <label className="group flex w-full items-center gap-2 cursor-pointer">
                          <Checkbox
                            data-testid="confirm-checkbox-s1-esd-asf-lookup"
                            checked={asfEsdLookupEnabled}
                            disabled={busy}
                            onChange={(event) => {
                              setAsfEsdLookupEnabled(event.target.checked);
                            }}
                          />
                          <span className="font-medium text-sp-text">
                            {t("panels.downloadDestination.s1SafeEsdAsfLookupToggle")}
                          </span>
                        </label>
                        {asfEsdLookupEnabled && asfEsdLookupLoading && (
                          <div
                            data-testid="confirm-s1-safe-esd-asf-loading"
                            className="flex items-center gap-1.5 pl-6 text-sp-text-secondary"
                          >
                            <Loader2 className="h-3 w-3 animate-spin shrink-0" />
                            <span>{t("panels.downloadDestination.s1SafeEsdAsfLookupLoading")}</span>
                          </div>
                        )}
                        {asfEsdLookupEnabled && !asfEsdLookupLoading && asfEsdLookupError && (
                          <div
                            data-testid="confirm-s1-safe-esd-asf-error"
                            className="pl-6 text-sp-warning-text"
                          >
                            {t("panels.downloadDestination.s1SafeEsdAsfLookupError", {
                              error: asfEsdLookupError,
                            })}
                          </div>
                        )}
                        {asfEsdLookupEnabled && !asfEsdLookupLoading && asfEsdLookupResult && (
                          <div
                            data-testid="confirm-s1-safe-esd-asf-summary"
                            className="pl-6 text-sp-accent font-medium"
                          >
                            {asfEsdLookupResult.covered_dates === 0
                              ? t("panels.downloadDestination.s1SafeEsdAsfLookupSummaryNone", {
                                  total: asfEsdLookupResult.total_single_burst_dates,
                                })
                              : asfEsdLookupResult.missing_boundary_dates > 0
                                ? t("panels.downloadDestination.s1SafeEsdAsfLookupSummaryPartial", {
                                    completed: asfEsdLookupResult.covered_dates,
                                    total: asfEsdLookupResult.total_single_burst_dates,
                                    missing: asfEsdLookupResult.missing_boundary_dates,
                                    addedCount: asfEsdLookupResult.neighbors.length,
                                    directions: asfDirectionsText,
                                    sizeSuffix: asfSizeSuffix,
                                  })
                                : t("panels.downloadDestination.s1SafeEsdAsfLookupSummaryComplete", {
                                    completed: asfEsdLookupResult.covered_dates,
                                    total: asfEsdLookupResult.total_single_burst_dates,
                                    addedCount: asfEsdLookupResult.neighbors.length,
                                    directions: asfDirectionsText,
                                    sizeSuffix: asfSizeSuffix,
                                  })}
                          </div>
                        )}
                      </div>
                    </div>
                  );
                })()}
                {s1SafePlan && s1SafePlan.sbas_tracks.length > 0 && (
                  <div
                    data-testid="confirm-s1-safe-sbas-summary"
                    className="rounded-sp-sm border border-sp-line bg-sp-surface-muted px-2.5 py-2 text-sp-text-secondary space-y-1"
                  >
                    <div className="font-semibold text-sp-text">
                      {t("panels.downloadDestination.s1SafeSbasTitle")}
                    </div>
                    {s1SafePlan.sbas_tracks.map((track) => (
                      <div
                        key={`${track.track_number}:${track.pass_direction ?? ""}:${track.subswath}:${track.polarization}`}
                        className="space-y-0.5"
                      >
                        <div>
                          {t("panels.downloadDestination.s1SafeSbasTrackSummary", {
                            trackLabel: formatTrackLabel(track.track_number, track.pass_direction),
                            subswath: track.subswath,
                            pol: track.polarization,
                            bursts: track.recommended_common_burst_ids.join(", ") || "—",
                          })}{" "}
                          <span
                            data-testid="confirm-s1-safe-sbas-complete-dates"
                            className="whitespace-nowrap tabular-nums"
                          >
                            · {t("panels.downloadDestination.s1SafeSbasCompleteDates", {
                              complete: track.complete_date_count,
                              total: track.total_dates,
                            })}
                          </span>
                        </div>
                        {track.incomplete_dates.length > 0 && (
                          <div className="text-sp-warning-text">
                            {t("panels.downloadDestination.s1SafeSbasIncompleteDates", {
                              details: track.incomplete_dates
                                .map((d) => `${d.acquisition_date} (-${d.missing_relative_burst_ids.join(",")})`)
                                .join("; "),
                            })}
                          </div>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        )}

        {showSentinel1Companions && state.draft.acquisition.frozenParameters.allow_companion_orbit === true && (
          <div className={showS1SafeReconstructToggle ? "mt-3 space-y-1.5 text-sm border-t border-border/50 pt-3" : "mt-4 space-y-1.5 text-sm"}>
            <label className="group flex w-full items-center gap-2.5 cursor-pointer py-0.5">
              <Checkbox
                checked={state.draft.acquisition.frozenParameters.download_orbit === true}
                disabled={busy}
                onChange={(event) => {
                  const enabled = event.target.checked;
                  dispatch({ type: "companion_orbit_changed", enabled });
                }}
              />
              <span>{t("panels.downloadDestination.companionOrbitOption")}</span>
            </label>
            <p className="text-xs text-muted-foreground break-all">
              {t("panels.downloadDestination.sarscapeDirectory", { path: state.outputRoot.replace(/[\/]+$/, "") || t("panels.downloadDestination.selectedSlcDirectory") })}
            </p>
            <p className="text-xs text-muted-foreground">{t("panels.downloadDestination.orbitProgressNote")}</p>
          </div>
        )}

        {showSentinel1Companions && state.draft.acquisition.frozenParameters.allow_companion_gacos === true && (
          <div className="mt-3 space-y-1.5 text-sm border-t border-border/50 pt-3">
            <label className="group flex w-full items-center gap-2.5 cursor-pointer py-0.5">
              <Checkbox
                data-testid="confirm-checkbox-gacos"
                checked={state.draft.acquisition.frozenParameters.request_gacos === true}
                disabled={busy}
                onChange={(event) => {
                  const enabled = event.target.checked;
                  dispatch({ type: "companion_gacos_changed", enabled });
                }}
              />
              <span>{t("panels.downloadDestination.companionGacosWithZtd", { label: t("panels.downloadDestination.companionGacos") })}</span>
            </label>
            <p className="text-xs text-muted-foreground">
              {t("panels.downloadDestination.companionGacosNote")}
            </p>
          </div>
        )}

        {onConfirmSarCompanions && showSentinel1Companions && (
          <div
            data-testid="confirm-sar-companion-section"
            className="mt-3 space-y-2 text-sm border-t border-sp-line pt-3"
          >
            <div className="text-xs font-semibold text-sp-text">
              {t("panels.downloadDestination.companionSectionTitle")}
            </div>
            <label className="group flex w-full items-center gap-2.5 cursor-pointer py-0.5">
              <Checkbox
                data-testid="confirm-checkbox-dem"
                checked={sarIncludeDem}
                disabled={busy}
                onChange={(event) => setSarIncludeDem(event.target.checked)}
              />
              <span className="text-sp-text">{t("panels.downloadDestination.companionDemOption")}</span>
            </label>
            {sarIncludeDem && (
              <div
                data-testid="confirm-dem-subtoggles"
                className="ml-6 flex flex-col gap-1 border-l border-sp-line pl-3 text-xs"
              >
                <label className="group flex w-full items-center gap-2.5 cursor-pointer py-0.5">
                  <Checkbox
                    data-testid="confirm-checkbox-dem-wgs84"
                    checked={demConvertToWgs84}
                    disabled={busy}
                    onChange={(event) => setDemConvertToWgs84(event.target.checked)}
                  />
                  <span className="text-sp-text-secondary">
                    {t("panels.downloadDestination.companionDemWgs84")}
                  </span>
                </label>
                <label className="group flex w-full items-center gap-2.5 cursor-pointer py-0.5">
                  <Checkbox
                    data-testid="confirm-checkbox-dem-sarscape"
                    checked={demExportSarscape}
                    disabled={busy}
                    onChange={(event) => setDemExportSarscape(event.target.checked)}
                  />
                  <span className="text-sp-text-secondary">
                    {t("panels.downloadDestination.companionDemSarscape")}
                  </span>
                </label>
              </div>
            )}
          </div>
        )}

        {state.draft.acquisition.kind === "sentinel2" && sentinel2Parameters && (
          <>
            <div className="mt-4 border-t border-sp-line pt-3.5">
              <fieldset className="space-y-2 border-0 p-0 text-sm">
                <legend className="mb-1.5 text-xs font-semibold text-sp-text">{t("panels.downloadDestination.deliveryForm")}</legend>
                <label className="flex items-start gap-2">
                  <input
                    type="radio"
                    name="sentinel2-delivery-form"
                    value="safe_archive"
                    className={RADIO_INPUT_CLASS}
                    checked={sentinel2Delivery === "safe_archive"}
                    disabled={busy || sentinel2Parameters.safe_archive_available !== true}
                    onChange={() => dispatch({ type: "sentinel2_delivery_changed", deliveryForm: "safe_archive" })}
                  />
                  <span>
                    <span className="block font-medium">{t("panels.downloadDestination.safeProduct")}</span>
                    <span className="block text-xs text-muted-foreground">
                      {t("panels.downloadDestination.safeProductDescription")}
                    </span>
                  </span>
                </label>
                <label className="flex items-start gap-2">
                  <input
                    type="radio"
                    name="sentinel2-delivery-form"
                    value="analysis_bands"
                    className={RADIO_INPUT_CLASS}
                    checked={sentinel2Delivery === "analysis_bands"}
                    disabled={busy || sentinel2Parameters.analysis_bands_available !== true}
                    onChange={() => dispatch({ type: "sentinel2_delivery_changed", deliveryForm: "analysis_bands" })}
                  />
                  <span>
                    <span className="block font-medium">{t("panels.downloadDestination.analysisBands")}</span>
                    <span className="block text-xs text-muted-foreground">
                      {sentinel2IsL1c
                        ? t("panels.downloadDestination.s2L1cAnalysisBandsDesc")
                        : t("panels.downloadDestination.analysisBandsDescription")}
                    </span>
                  </span>
                </label>
                {sentinel2Parameters.safe_archive_available !== true && (
                  <p className="text-xs text-amber-700 dark:text-amber-300">
                    {t("panels.downloadDestination.safeUnavailable")}
                    {onOpenAccountSettings && (
                      <button
                        type="button"
                        data-testid="confirm-open-cdse-account-btn"
                        disabled={busy}
                        onClick={() => onOpenAccountSettings("cdse")}
                        className="ml-2 inline-flex items-center font-medium text-sp-accent underline hover:opacity-80 disabled:opacity-50 cursor-pointer"
                      >
                        {t("panels.downloadDestination.openCdseAccountBtn")}
                      </button>
                    )}
                  </p>
                )}
              </fieldset>
            </div>

            {sentinel2Delivery === "analysis_bands" && (
              <div className="mt-4 border-t border-sp-line pt-3.5">
                <fieldset className="space-y-2 border-0 p-0 text-sm">
                  <legend className="mb-1.5 text-xs font-semibold text-sp-text">{t("panels.downloadDestination.analysisBandContent")}</legend>
                  {([
                    ["true_color", t("panels.downloadDestination.presetTrueColor"), "B02 + B03 + B04"],
                    ["vegetation", t("panels.downloadDestination.presetVegetation"), sentinel2IsL1c ? "B08 + B04 + B03 + B02" : "B04 + B08"],
                    ["all_10m", t("panels.downloadDestination.presetAll10m"), "B02 + B03 + B04 + B08"],
                    [
                      "all_reflectance",
                      t("panels.downloadDestination.presetAllReflectance"),
                      sentinel2IsL1c
                        ? t("panels.downloadDestination.s2L1cAllReflectanceDesc")
                        : t("panels.downloadDestination.presetAllReflectanceDescription"),
                    ],
                    ["custom", t("panels.downloadDestination.presetCustom"), t("panels.downloadDestination.presetCustomDescription")],
                  ] as const).map(([preset, label, description]) => (
                    <label key={preset} className="flex items-start gap-2">
                      <input
                        type="radio"
                        name="sentinel2-band-preset"
                        value={preset}
                        className={RADIO_INPUT_CLASS}
                        checked={sentinel2BandPreset === preset}
                        disabled={busy}
                        onChange={() => dispatch({ type: "sentinel2_band_preset_changed", preset })}
                      />
                      <span>
                        <span className="block font-medium">{label}</span>
                        <span className="block text-xs text-muted-foreground">{description}</span>
                      </span>
                    </label>
                  ))}
                  <div className="rounded-md bg-sp-surface-muted px-2.5 py-1.5 text-xs text-sp-text-secondary">
                    {t("panels.downloadDestination.selectedBands", { selected: sentinel2SelectedBandKeys.length, total: sentinel2BandCatalog.length })}
                    {" · "}{sentinel2BandPresetLabel(sentinel2BandPreset)}
                  </div>
                  {sentinel2BandPreset === "custom" && (
                    <div className="max-h-64 space-y-0.5 overflow-y-auto rounded-sp-md border border-sp-line bg-sp-card p-1.5">
                      {sentinel2BandCatalog.map((band) => (
                        <label key={band.key} className="group flex items-start gap-2.5 rounded-sp-sm px-2 py-1.5 cursor-pointer hover:bg-sp-hover">
                          <Checkbox
                            className="mt-0.5"
                            checked={sentinel2SelectedBandSet.has(band.key)}
                            disabled={busy}
                            onChange={() => dispatch({ type: "sentinel2_band_toggled", bandKey: band.key })}
                          />
                          <span className="min-w-0 flex-1">
                            <span className="flex flex-wrap items-baseline justify-between gap-x-2">
                              <span className="font-medium">{band.label}</span>
                              <span className="font-mono text-xs text-muted-foreground">{band.resolutionM} m</span>
                            </span>
                            <span className="block text-xs text-muted-foreground">{band.description}</span>
                          </span>
                        </label>
                      ))}
                    </div>
                  )}
                  <p className="text-xs text-muted-foreground">
                    {sentinel2IsL1c
                      ? t("panels.downloadDestination.s2L1cAnalysisBandsNote")
                      : t("panels.downloadDestination.analysisBandsNote")}
                  </p>
                </fieldset>
              </div>
            )}
          </>
        )}

        {state.draft.acquisition.kind === "hls" && hlsParameters && (
          <div className="mt-4 border-t border-sp-line pt-3.5">
            <fieldset className="space-y-2 border-0 p-0 text-sm">
              <legend className="mb-1.5 text-xs font-semibold text-sp-text">
                {t("panels.downloadDestination.analysisBandContent")}
              </legend>
              {([
                ["true_color", t("panels.downloadDestination.presetTrueColor"), "B04 + B03 + B02 (30 m COG)"],
                ["false_color", t("panels.downloadDestination.presetFalseColor"), hlsProductVal === "L30" ? "B05 + B04 + B03" : "B8A + B04 + B03"],
                ["swir", t("panels.downloadDestination.presetSwir"), hlsProductVal === "L30" ? "B07 + B06 + B04" : "B12 + B11 + B04"],
                ["all_bands", t("panels.downloadDestination.presetAllHlsBands"), t("panels.downloadDestination.presetAllHlsBandsDesc", { count: hlsBandCatalog.length })],
                ["custom", t("panels.downloadDestination.presetCustom"), t("panels.downloadDestination.presetCustomDescription")],
              ] as const).map(([preset, label, description]) => (
                <label key={preset} className="flex items-start gap-2">
                  <input
                    type="radio"
                    name="hls-band-preset"
                    value={preset}
                    className={RADIO_INPUT_CLASS}
                    checked={hlsBandPreset === preset}
                    disabled={busy}
                    onChange={() => dispatch({ type: "hls_band_preset_changed", preset })}
                  />
                  <span>
                    <span className="block font-medium">{label}</span>
                    <span className="block text-xs text-muted-foreground">{description}</span>
                  </span>
                </label>
              ))}
              <div className="rounded-md bg-sp-surface-muted px-2.5 py-1.5 text-xs text-sp-text-secondary">
                {t("panels.downloadDestination.selectedBands", {
                  selected: hlsSelectedBandKeys.length,
                  total: hlsBandCatalog.length,
                })}
              </div>
              {hlsBandPreset === "custom" && (
                <div className="max-h-64 space-y-0.5 overflow-y-auto rounded-sp-md border border-sp-line bg-sp-card p-1.5">
                  {hlsBandCatalog.map((band) => (
                    <label key={band.key} className="group flex items-start gap-2.5 rounded-sp-sm px-2 py-1.5 cursor-pointer hover:bg-sp-hover">
                      <Checkbox
                        className="mt-0.5"
                        checked={hlsSelectedBandSet.has(band.key)}
                        disabled={busy}
                        onChange={() => dispatch({ type: "hls_band_toggled", bandKey: band.key })}
                      />
                      <span className="min-w-0 flex-1">
                        <span className="flex flex-wrap items-baseline justify-between gap-x-2">
                          <span className="font-medium">{band.label}</span>
                          <span className="font-mono text-xs text-muted-foreground">{band.resolutionM} m</span>
                        </span>
                        <span className="block text-xs text-muted-foreground">{band.description}</span>
                      </span>
                    </label>
                  ))}
                </div>
              )}
            </fieldset>
          </div>
        )}

        {state.draft.acquisition.kind === "landsat" && landsatParameters && (
          <>
            <div className="mt-4 border-t border-sp-line pt-3.5">
              <fieldset className="space-y-2 border-0 p-0 text-sm">
                <legend className="mb-1.5 text-xs font-semibold text-sp-text">{t("panels.downloadDestination.downloadContent")}</legend>
                {([
                  ["all", t("panels.downloadDestination.completeProduct"), landsatAssets.length > 0 ? t("panels.downloadDestination.fileCount", { files: landsatAssets.length }) : t("panels.downloadDestination.completeProduct")],
                  ["surface_reflectance", t("panels.downloadDestination.surfaceReflectance"), landsatAssets.length > 0 ? t("panels.downloadDestination.surfaceReflectanceDescription") : t("panels.downloadDestination.fileListRequired")],
                  ["surface_temperature", t("panels.downloadDestination.surfaceTemperature"), t("panels.downloadDestination.surfaceTemperatureDescription")],
                  ["custom", t("panels.downloadDestination.customFiles"), t("panels.downloadDestination.customFilesDescription")],
                ] as const).filter(([selection]) => landsatParameters.batch_complete_files !== true || selection === "all")
                  .map(([selection, label, description]) => {
                  const disabled = busy
                    || (selection !== "all" && landsatAssets.length === 0)
                    || (selection === "surface_temperature" && !landsatHasSurfaceTemperature(landsatAssets));
                  return (
                    <label key={selection} className="flex items-start gap-2">
                      <input
                        type="radio"
                        name="landsat-content-selection"
                        value={selection}
                        className={RADIO_INPUT_CLASS}
                        checked={landsatContentSelection === selection}
                        disabled={disabled}
                        onChange={() => dispatch({ type: "landsat_content_changed", selection })}
                      />
                      <span>
                        <span className="block font-medium">{label}</span>
                        <span className="block text-xs text-muted-foreground">{description}</span>
                      </span>
                    </label>
                  );
                })}
                {landsatAssets.length > 0 && (
                  <div className="rounded-md bg-sp-surface-muted px-2.5 py-1.5 text-xs text-sp-text-secondary">
                    {t("panels.downloadDestination.selectedFiles", { selected: landsatSelectedAssetKeys.length, total: landsatAssets.length })}
                    {landsatSelectedAssetKeys.length > 0 ? ` · ${formatByteSize(landsatSelectedSize)}` : ""}
                  </div>
                )}
                {landsatContentSelection === "custom" && landsatAssets.length > 0 && (
                  <div className="max-h-64 space-y-0.5 overflow-y-auto rounded-sp-md border border-sp-line bg-sp-card p-1.5">
                    {landsatAssets.map((asset) => (
                      <label key={asset.asset_key} className="group flex items-start gap-2.5 rounded-sp-sm px-2 py-1.5 cursor-pointer hover:bg-sp-hover">
                        <Checkbox
                          className="mt-0.5"
                          checked={landsatSelectedAssetSet.has(asset.asset_key)}
                          disabled={busy}
                          onChange={() => dispatch({ type: "landsat_asset_toggled", assetKey: asset.asset_key })}
                        />
                        <span className="min-w-0 flex-1">
                          <span className="flex flex-wrap items-baseline justify-between gap-x-2">
                            <span className="font-medium">{landsatAssetDisplayName(asset.asset_key)}</span>
                            <span className="font-mono text-xs text-muted-foreground">{formatByteSize(asset.size_bytes)}</span>
                          </span>
                          <span className="block truncate font-mono text-xs text-muted-foreground" title={asset.file_name}>
                            {asset.file_name}
                          </span>
                          <span className="block text-xs text-muted-foreground">{landsatAssetRoleLabel(asset.role)}</span>
                        </span>
                      </label>
                    ))}
                  </div>
                )}
                {landsatAssets.length === 0 && landsatParameters.batch_complete_files !== true && (
                  <p className="text-xs text-muted-foreground">{t("panels.downloadDestination.noFileList")}</p>
                )}
              </fieldset>
            </div>

            {landsatPartialSelection ? (
              <div className="mt-4 rounded-sp-md border border-sp-line bg-sp-surface-muted/60 px-3 py-2 text-xs text-sp-text-secondary">
                {t("panels.downloadDestination.expandedFilesNote")}
              </div>
            ) : (
              <div className="mt-4 border-t border-sp-line pt-3.5">
                <fieldset className="space-y-2 border-0 p-0 text-sm">
                  <legend className="mb-1.5 text-xs font-semibold text-sp-text">{t("panels.downloadDestination.deliveryForm")}</legend>
                  <label className="flex items-start gap-2">
                    <input
                      type="radio"
                      name="landsat-delivery-form"
                      value="official_archive"
                      className={RADIO_INPUT_CLASS}
                      checked={landsatDelivery === "official_archive"}
                      disabled={busy || landsatParameters.official_archive_available !== true}
                      onChange={() => dispatch({ type: "landsat_delivery_changed", deliveryForm: "official_archive" })}
                    />
                    <span>
                      <span className="block font-medium">{t("panels.downloadDestination.officialArchive")}</span>
                      <span className="block text-xs text-muted-foreground">{t("panels.downloadDestination.officialArchiveDescription")}</span>
                    </span>
                  </label>
                  <label className="flex items-start gap-2">
                    <input
                      type="radio"
                      name="landsat-delivery-form"
                      value="complete_asset_set"
                      className={RADIO_INPUT_CLASS}
                      checked={landsatDelivery === "complete_asset_set"}
                      disabled={busy || landsatParameters.complete_asset_set_available !== true}
                      onChange={() => dispatch({ type: "landsat_delivery_changed", deliveryForm: "complete_asset_set" })}
                    />
                    <span>
                      <span className="block font-medium">{t("panels.downloadDestination.expandedFileSet")}</span>
                      <span className="block text-xs text-muted-foreground">{t("panels.downloadDestination.expandedFileSetDescription")}</span>
                    </span>
                  </label>
                  {landsatParameters.official_archive_available !== true && (
                    <p className="text-xs text-amber-700 dark:text-amber-300">
                      {typeof landsatParameters.official_archive_unavailable_reason === "string"
                        ? landsatParameters.official_archive_unavailable_reason
                        : t("panels.downloadDestination.officialArchiveUnavailable")}
                      {onOpenAccountSettings && (
                        <button
                          type="button"
                          data-testid="confirm-open-usgs-account-btn"
                          disabled={busy}
                          onClick={() => onOpenAccountSettings("usgs_m2m")}
                          className="ml-2 inline-flex items-center font-medium text-sp-accent underline hover:opacity-80 disabled:opacity-50 cursor-pointer"
                        >
                          {t("panels.downloadDestination.openUsgsAccountBtn")}
                        </button>
                      )}
                    </p>
                  )}
                </fieldset>
              </div>
            )}
          </>
        )}

        {state.status === "submitting" && preparationRequestId && (
          <OpticalPreparationStatus requestId={preparationRequestId} total={state.draft.selectedProductCount} />
        )}
        {state.error && (
          <div role="alert" className="mt-3 flex flex-wrap items-center justify-between gap-2 max-h-60 overflow-auto whitespace-pre-wrap break-words rounded-sp-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-sm text-destructive">
            <span className="min-w-0 flex-1">{state.error}</span>
            <div className="flex items-center gap-2 shrink-0">
              {onOpenAccountSettings
                && state.draft.acquisition.frozenParameters?.resource_id === "auxiliary.xyz-tiles.v1"
                && (
                  String(state.draft.acquisition.frozenParameters?.tile_source_label ?? "").startsWith("tianditu")
                  || ["tianditu_cia", "tianditu_cva"].includes(
                    String(state.draft.acquisition.frozenParameters?.overlay_source ?? ""),
                  )
                )
                && /天地图|Tianditu|天地図/.test(state.error) && (
                  <button
                    type="button"
                    data-testid="confirm-open-tianditu-account-btn"
                    disabled={busy}
                    onClick={() => (onOpenAccountSettings as (accountId?: string) => void)("tianditu")}
                    className="inline-flex items-center font-medium text-sp-accent underline hover:opacity-80 disabled:opacity-50 cursor-pointer"
                  >
                    {t("errors.bridgeText.openTiandituAccount")}
                  </button>
                )}
              <Button
                type="button"
                variant="outline"
                size="sm"
                data-testid="confirm-retry-btn"
                disabled={confirmDisabled}
                onClick={() => void handleConfirm()}
              >
                {t("downloads.task.retry")}
              </Button>
            </div>
          </div>
        )}
        </div>

        <div className="flex shrink-0 items-center justify-end gap-2 border-t border-sp-line bg-sp-surface-muted/40 px-5 py-3">
          {cancelError && <span role="alert" className="text-xs text-destructive">{cancelError}</span>}
          {state.status === "submitting" && onCancelPreparation && (
            <Button type="button" variant="outline" disabled={cancelPending} onClick={() => void cancelPreparation()}>
              {cancelPending ? t("panels.downloadDestination.cancelling") : t("panels.downloadDestination.cancelPreparation")}
            </Button>
          )}
          <Button type="button" variant="outline" disabled={busy} onClick={onCancel}>{t("panels.downloadDestination.cancel")}</Button>
          <Button
            type="button"
            aria-busy={state.status === "submitting"}
            disabled={confirmDisabled}
            onClick={() => void handleConfirm()}
            className="min-w-[120px] justify-center"
          >
            {showSubmittingSpinner && <Loader2 className="h-4 w-4 shrink-0 animate-spin" />}
            <span>{t("panels.downloadDestination.createTask")}</span>
          </Button>
        </div>
      </div>
    </ModalOverlay>
  );
}
