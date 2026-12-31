/**
 * OpenScienceDiscoveryPanel.tsx
 * Federated Open Science discovery panel (DataCite / Zenodo / Figshare / STAC Index /
 * Data.gov CKAN / OWID / NTAD ArcGIS / Curated Geoscience Picks) rendered inside
 * DataSourceCatalogModal's "Open Science" tab.
 */

import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  Search,
  ExternalLink,
  Copy,
  Check,
  ChevronDown,
  ChevronUp,
  Download,
  FileText,
  FolderOpen,
  Globe,
  AlertCircle,
  AlertTriangle,
  Layers,
  Loader2,
  RefreshCw,
  MapPin,
  ShieldCheck,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { useI18n } from "@/i18n";
import { openExternalUrl, revealLocalFile, type Bbox } from "@/lib/bridge";
import { formatBridgeErrorValue } from "@/lib/bridgeErrorFormat";
import { explainMessageKey } from "@/shell/api/errorExplanations";
import { MAP_GENERAL_FOOTPRINT_COLOR } from "@/lib/sceneFootprintColor";
import { unifiedMapLayerStore } from "@/lib/mapLayers/unifiedMapLayerStore";
import type {
  MapWorkspaceId,
  UnifiedMapLayer,
  UnifiedMapLayerInput,
} from "@/lib/mapLayers/unifiedTypes";
import {
  downloadOpenScienceFileToWorkspace,
  downloadOwidToWorkspace,
  listStacIndexCatalogs,
  queryArcgisLayer,
  resolveOpenScienceRepoFiles,
  searchOpenScienceDatasets,
  type ArcgisLayerQueryResult,
  type OpenScienceBbox,
  type OpenScienceDatasetHit,
  type OpenScienceDownloadFileResult,
  type OpenScienceFileAsset,
  type OpenScienceInvoker,
  type OpenScienceSearchResponse,
  type OpenScienceSource,
  type OwidMaterializedResult,
} from "@/lib/openScienceBridge";

const ALL_OPEN_SCIENCE_SOURCES: readonly OpenScienceSource[] = [
  "datacite",
  "zenodo",
  "figshare",
  "stac_index",
  "ckan",
  "owid",
  "arcgis_feature",
  "curated_picks",
];

const DEFAULT_OPEN_SCIENCE_SOURCES: readonly OpenScienceSource[] = [
  "datacite",
  "zenodo",
  "figshare",
  "stac_index",
  "curated_picks",
];

const RESOURCE_FORMAT_FILTERS = [
  "GEOJSON",
  "CSV",
  "GEOTIFF",
  "SHAPEFILE",
  "PARQUET",
  "NETCDF",
] as const;

const SOURCE_LABELS: Record<OpenScienceSource, string> = {
  datacite: "DataCite",
  zenodo: "Zenodo",
  figshare: "Figshare",
  stac_index: "STAC Index",
  ckan: "Data.gov / CKAN",
  owid: "OWID",
  arcgis_feature: "NTAD / ArcGIS",
  curated_picks: "Curated Picks",
};

function shortOverlayHash(input: string): string {
  let h = 2166136261;
  for (let i = 0; i < input.length; i += 1) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0).toString(16).padStart(8, "0");
}

function extractOwidSlug(hit: OpenScienceDatasetHit): string | null {
  if (hit.source !== "owid") return null;
  const stripped = hit.id.replace(/^owid:/i, "").trim();
  return /^[a-z0-9][a-z0-9-]*$/.test(stripped) ? stripped : null;
}

function extractArcgisLayerId(hit: OpenScienceDatasetHit): string | null {
  if (hit.source !== "arcgis_feature") return null;
  const candidate = (hit.portal_id ?? hit.id.replace(/^arcgis:/i, "")).trim();
  return candidate.length > 0 ? candidate : null;
}

function formatByteSize(bytes: number | null | undefined): string | null {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return null;
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1)} MB`;
  const gb = mb / 1024;
  return `${gb.toFixed(2)} GB`;
}

function isPrivateOrLoopbackIpv4(hostname: string): boolean {
  const parts = hostname.split(".");
  if (parts.length !== 4) return false;
  const nums = parts.map((p) => (/^\d+$/.test(p) ? Number(p) : Number.NaN));
  if (nums.some((n) => !Number.isInteger(n) || n < 0 || n > 255)) return false;
  const [a, b] = nums;
  if (a === 0 || a === 10 || a === 127) return true;
  if (a === 169 && b === 254) return true;
  if (a === 192 && b === 168) return true;
  if (a === 172 && b >= 16 && b <= 31) return true;
  if (a === 100 && b >= 64 && b <= 127) return true;
  return false;
}

export function sanitizeOpenScienceHttpsUrl(raw: string | null | undefined): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (parsed.protocol !== "https:") return null;
  if (parsed.username || parsed.password) return null;
  const host = parsed.hostname.toLowerCase().replace(/\.+$/, "");
  if (!host || !host.includes(".")) return null;
  if (host.startsWith("[") || host.includes(":")) return null;
  if (
    host === "localhost" ||
    host.endsWith(".localhost") ||
    host.endsWith(".local") ||
    host.endsWith(".internal")
  ) {
    return null;
  }
  if (isPrivateOrLoopbackIpv4(host)) return null;
  return parsed.toString();
}

export function formatOpenScienceError(err: unknown): string {
  if (err instanceof Error) {
    const withCode = err as Error & { code?: unknown; message_key?: unknown; context?: unknown };
    if (typeof withCode.code === "string" && withCode.code.trim()) {
      const base = formatBridgeErrorValue(withCode);
      const ctx = typeof withCode.context === "string" ? withCode.context.trim() : "";
      return ctx && !base.includes(ctx) ? `${base} (${ctx})` : base;
    }
    const msg = err.message.trim();
    if (msg && msg !== "[object Object]") return msg;
    return formatBridgeErrorValue(err);
  }
  if (typeof err === "string") {
    const trimmed = err.trim();
    if (trimmed && trimmed !== "[object Object]") return trimmed;
    return formatBridgeErrorValue(err);
  }
  if (err && typeof err === "object") {
    const record = err as Record<string, unknown>;
    const ctx = typeof record.context === "string" ? record.context.trim() : "";
    if (typeof record.code === "string" && record.code.trim()) {
      const base = formatBridgeErrorValue(record);
      return ctx && !base.includes(ctx) ? `${base} (${ctx})` : base;
    }
    if (typeof record.message_key === "string" && record.message_key.trim()) {
      const explained = explainMessageKey(record.message_key.trim());
      if (explained) return ctx && !explained.includes(ctx) ? `${explained} (${ctx})` : explained;
    }
    const base = formatBridgeErrorValue(record);
    return ctx && !base.includes(ctx) ? `${base} (${ctx})` : base;
  }
  return formatBridgeErrorValue(err);
}

function isRepoLandingUrl(safeUrl: string | null): boolean {
  if (!safeUrl) return false;
  try {
    const host = new URL(safeUrl).hostname.toLowerCase();
    return (
      host === "zenodo.org" ||
      host.endsWith(".zenodo.org") ||
      host === "figshare.com" ||
      host.endsWith(".figshare.com")
    );
  } catch {
    return false;
  }
}

function isResolvableDataCiteHit(hit: OpenScienceDatasetHit): boolean {
  const doi = (hit.doi ?? "").trim().toLowerCase();
  if (doi.startsWith("10.5281/zenodo.") || doi.startsWith("10.6084/m9.figshare.")) {
    return true;
  }
  return isRepoLandingUrl(sanitizeOpenScienceHttpsUrl(hit.landing_url));
}

export function normalizeOpenScienceResolveTarget(hit: OpenScienceDatasetHit): string {
  const doi = (hit.doi ?? "").trim();
  const doiLower = doi.toLowerCase();
  const safeUrl = sanitizeOpenScienceHttpsUrl(hit.landing_url);
  if (hit.source === "datacite") {
    if (doiLower.startsWith("10.5281/zenodo.") || doiLower.startsWith("10.6084/m9.figshare.")) {
      return doi;
    }
    if (safeUrl && isRepoLandingUrl(safeUrl)) {
      return safeUrl;
    }
    if (doi) return doi;
  } else {
    if (doi) return doi;
    if (safeUrl && isRepoLandingUrl(safeUrl)) {
      return safeUrl;
    }
  }
  const rawId = (hit.id ?? "").trim();
  const stripped = rawId
    .replace(/^(?:zenodo|figshare|datacite|stac_index|ckan|owid|arcgis|curated_picks):/i, "")
    .trim();
  return stripped || safeUrl || rawId;
}

function toOpenScienceBbox(bbox?: Bbox | null): OpenScienceBbox | undefined {
  if (!bbox) return undefined;
  const { west, south, east, north } = bbox;
  if (
    !Number.isFinite(west) ||
    !Number.isFinite(south) ||
    !Number.isFinite(east) ||
    !Number.isFinite(north)
  ) {
    return undefined;
  }
  return [west, south, east, north];
}

export type OpenScienceRegisterLayerFn = (
  workspaceId: MapWorkspaceId,
  input: UnifiedMapLayerInput,
  options?: {
    autoZoom?: boolean;
    placeOnTop?: boolean;
    preserveExistingStyle?: boolean;
    zoomNonce?: number;
  },
) => UnifiedMapLayer;

const defaultOpenScienceRegisterLayer: OpenScienceRegisterLayerFn = (
  workspaceId,
  input,
  options,
) => unifiedMapLayerStore.upsertLayer(workspaceId, input, options);

export interface OpenScienceDiscoveryPanelProps {
  initialQuery?: string;
  workingBbox?: Bbox | null;
  invoker?: OpenScienceInvoker;
  mapWorkspaceId?: MapWorkspaceId;
  workspaceId?: string | null;
  onRegisterLayer?: OpenScienceRegisterLayerFn;
}

export function OpenScienceDiscoveryPanel({
  initialQuery = "",
  workingBbox,
  invoker,
  mapWorkspaceId = "manual",
  workspaceId,
  onRegisterLayer = defaultOpenScienceRegisterLayer,
}: OpenScienceDiscoveryPanelProps) {
  const { t } = useI18n();
  const effectiveWorkspaceId = workspaceId?.trim() || undefined;

  const [query, setQuery] = useState(initialQuery);
  const [selectedSources, setSelectedSources] = useState<OpenScienceSource[]>([
    ...DEFAULT_OPEN_SCIENCE_SOURCES,
  ]);
  const [selectedFormats, setSelectedFormats] = useState<string[]>([]);
  const [useAoiBbox, setUseAoiBbox] = useState(false);

  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [response, setResponse] = useState<OpenScienceSearchResponse | null>(null);
  const [hasSearched, setHasSearched] = useState(false);

  const [expandedHitIds, setExpandedHitIds] = useState<Record<string, boolean>>({});
  const [loadingFilesIds, setLoadingFilesIds] = useState<Record<string, boolean>>({});
  const [resolvedFilesById, setResolvedFilesById] = useState<
    Record<string, OpenScienceFileAsset[]>
  >({});
  const [filesErrorById, setFilesErrorById] = useState<Record<string, string>>({});
  const [downloadingFileKeys, setDownloadingFileKeys] = useState<Record<string, boolean>>({});
  const [downloadedFilesByKey, setDownloadedFilesByKey] = useState<
    Record<string, OpenScienceDownloadFileResult>
  >({});
  const [downloadErrorByKey, setDownloadErrorByKey] = useState<Record<string, string>>({});
  const [owidSavingIds, setOwidSavingIds] = useState<Record<string, boolean>>({});
  const [owidSavedById, setOwidSavedById] = useState<Record<string, OwidMaterializedResult>>({});
  const [owidErrorById, setOwidErrorById] = useState<Record<string, string>>({});
  const [arcgisOverlayLoadingIds, setArcgisOverlayLoadingIds] = useState<Record<string, boolean>>({});
  const [arcgisOverlayById, setArcgisOverlayById] = useState<
    Record<string, ArcgisLayerQueryResult>
  >({});
  const [arcgisOverlayErrorById, setArcgisOverlayErrorById] = useState<Record<string, string>>({});
  const [copiedDoiId, setCopiedDoiId] = useState<string | null>(null);

  const isMountedRef = useRef(true);
  const searchSeqRef = useRef(0);
  const fileResolveGenRef = useRef(0);
  const copyTimerRef = useRef<number | null>(null);
  const loadingFilesIdsRef = useRef<Record<string, boolean>>({});
  const downloadingFileKeysRef = useRef<Record<string, boolean>>({});
  const owidSavingIdsRef = useRef<Record<string, boolean>>({});
  const arcgisOverlayLoadingIdsRef = useRef<Record<string, boolean>>({});
  const lastAutoQueryRef = useRef<string>("");
  const validBbox = toOpenScienceBbox(workingBbox);

  const getSourceLabel = useCallback(
    (source: OpenScienceSource | string): string => {
      if (source === "ckan") return t("panels.catalogModal.openScienceSourceCkan");
      if (source === "owid") return t("panels.catalogModal.openScienceSourceOwid");
      if (source === "arcgis_feature") return t("panels.catalogModal.openScienceSourceArcgis");
      if (source === "curated_picks") return t("panels.catalogModal.openScienceSourceCurated");
      return SOURCE_LABELS[source as OpenScienceSource] ?? source;
    },
    [t],
  );

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
        copyTimerRef.current = null;
      }
    };
  }, []);

  const resetPerHitTransientState = useCallback(() => {
    setExpandedHitIds({});
    setLoadingFilesIds({});
    loadingFilesIdsRef.current = {};
    setResolvedFilesById({});
    setFilesErrorById({});
    setDownloadingFileKeys({});
    downloadingFileKeysRef.current = {};
    setDownloadedFilesByKey({});
    setDownloadErrorByKey({});
    setOwidSavingIds({});
    owidSavingIdsRef.current = {};
    setOwidSavedById({});
    setOwidErrorById({});
    setArcgisOverlayLoadingIds({});
    arcgisOverlayLoadingIdsRef.current = {};
    setArcgisOverlayById({});
    setArcgisOverlayErrorById({});
  }, []);

  const runSearch = useCallback(
    async (
      overrideQuery?: string,
      overrideSources?: OpenScienceSource[],
      overrideFormats?: string[],
    ) => {
      const q = (overrideQuery ?? query).trim();
      const srcs = overrideSources ?? selectedSources;
      const fmts = overrideFormats ?? selectedFormats;
      const bboxParam = useAoiBbox ? validBbox : undefined;
      if (!q && !bboxParam && fmts.length === 0) return;
      if (srcs.length === 0) return;

      const seq = ++searchSeqRef.current;
      fileResolveGenRef.current += 1;
      resetPerHitTransientState();
      setLoading(true);
      setError(null);
      setHasSearched(true);
      try {
        const res = await searchOpenScienceDatasets(
          {
            query: q,
            sources: srcs,
            bbox: bboxParam,
            ...(fmts.length > 0 ? { resource_formats: fmts } : {}),
            page: 1,
            page_size: 20,
          },
          invoker
        );
        if (!isMountedRef.current || seq !== searchSeqRef.current) return;
        setResponse(res);
      } catch (err) {
        if (!isMountedRef.current || seq !== searchSeqRef.current) return;
        setError(formatOpenScienceError(err));
        setResponse(null);
      } finally {
        if (isMountedRef.current && seq === searchSeqRef.current) {
          setLoading(false);
        }
      }
    },
    [
      invoker,
      query,
      resetPerHitTransientState,
      selectedFormats,
      selectedSources,
      useAoiBbox,
      validBbox,
    ]
  );

  const handleBrowseStacIndex = useCallback(async () => {
    const seq = ++searchSeqRef.current;
    fileResolveGenRef.current += 1;
    resetPerHitTransientState();
    setLoading(true);
    setError(null);
    setHasSearched(true);
    try {
      const res = await listStacIndexCatalogs(query.trim() || undefined, 25, invoker);
      if (!isMountedRef.current || seq !== searchSeqRef.current) return;
      setResponse(res);
    } catch (err) {
      if (!isMountedRef.current || seq !== searchSeqRef.current) return;
      setError(formatOpenScienceError(err));
      setResponse(null);
    } finally {
      if (isMountedRef.current && seq === searchSeqRef.current) {
        setLoading(false);
      }
    }
  }, [invoker, query, resetPerHitTransientState]);

  useEffect(() => {
    const trimmed = initialQuery.trim();
    if (trimmed && trimmed !== lastAutoQueryRef.current) {
      lastAutoQueryRef.current = trimmed;
      setQuery(trimmed);
      void runSearch(trimmed, selectedSources);
    }
  }, [initialQuery, runSearch, selectedSources]);

  const toggleSource = (src: OpenScienceSource) => {
    setSelectedSources((prev) => {
      if (prev.includes(src)) {
        if (prev.length === 1) return prev; // keep at least 1 active
        return prev.filter((s) => s !== src);
      }
      return [...prev, src];
    });
  };

  const toggleFormatFilter = (fmt: string) => {
    setSelectedFormats((prev) =>
      prev.includes(fmt) ? prev.filter((f) => f !== fmt) : [...prev, fmt],
    );
  };

  const handleToggleFiles = async (hit: OpenScienceDatasetHit) => {
    const currentlyExpanded = Boolean(expandedHitIds[hit.id]);
    if (currentlyExpanded) {
      setExpandedHitIds((prev) => ({ ...prev, [hit.id]: false }));
      return;
    }

    setExpandedHitIds((prev) => ({ ...prev, [hit.id]: true }));
    if (
      hit.files_loaded ||
      resolvedFilesById[hit.id] ||
      loadingFilesIds[hit.id] ||
      loadingFilesIdsRef.current[hit.id]
    ) {
      return;
    }

    const doiOrId = normalizeOpenScienceResolveTarget(hit);
    if (!doiOrId) return;

    const gen = fileResolveGenRef.current;
    loadingFilesIdsRef.current[hit.id] = true;
    setLoadingFilesIds((prev) => ({ ...prev, [hit.id]: true }));
    setFilesErrorById((prev) => {
      const next = { ...prev };
      delete next[hit.id];
      return next;
    });

    try {
      const res = await resolveOpenScienceRepoFiles(
        { doi_or_id: doiOrId, source: hit.source },
        invoker
      );
      if (!isMountedRef.current || gen !== fileResolveGenRef.current) return;
      setResolvedFilesById((prev) => ({ ...prev, [hit.id]: res.files ?? [] }));
    } catch (err) {
      if (!isMountedRef.current || gen !== fileResolveGenRef.current) return;
      setFilesErrorById((prev) => ({ ...prev, [hit.id]: formatOpenScienceError(err) }));
    } finally {
      if (gen === fileResolveGenRef.current) {
        delete loadingFilesIdsRef.current[hit.id];
        if (isMountedRef.current) {
          setLoadingFilesIds((prev) => ({ ...prev, [hit.id]: false }));
        }
      }
    }
  };

  const handleCopyDoi = (hit: OpenScienceDatasetHit) => {
    if (!hit.doi) return;
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(hit.doi).catch(() => {});
    }
    if (copyTimerRef.current !== null) {
      window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = null;
    }
    setCopiedDoiId(hit.id);
    copyTimerRef.current = window.setTimeout(() => {
      copyTimerRef.current = null;
      if (!isMountedRef.current) return;
      setCopiedDoiId((prev) => (prev === hit.id ? null : prev));
    }, 1500);
  };

  const handleDownloadFileToProject = async (
    hit: OpenScienceDatasetHit,
    file: OpenScienceFileAsset,
    fileIdx: number,
    safeDownloadUrl: string,
  ) => {
    const fileKey = `${hit.id}::${fileIdx}`;
    if (downloadingFileKeysRef.current[fileKey]) return;

    const gen = fileResolveGenRef.current;
    downloadingFileKeysRef.current[fileKey] = true;
    setDownloadingFileKeys((prev) => ({ ...prev, [fileKey]: true }));
    setDownloadErrorByKey((prev) => {
      const next = { ...prev };
      delete next[fileKey];
      return next;
    });

    try {
      const saved = await downloadOpenScienceFileToWorkspace(
        {
          download_url: safeDownloadUrl,
          filename: file.name,
          checksum: file.checksum ?? null,
          expected_size_bytes: file.size_bytes ?? null,
          dataset_id: hit.doi ?? hit.id,
          ...(effectiveWorkspaceId ? { workspace_id: effectiveWorkspaceId } : {}),
        },
        invoker,
      );
      if (!isMountedRef.current || gen !== fileResolveGenRef.current) return;
      setDownloadedFilesByKey((prev) => ({ ...prev, [fileKey]: saved }));
    } catch (err) {
      if (!isMountedRef.current || gen !== fileResolveGenRef.current) return;
      setDownloadErrorByKey((prev) => ({ ...prev, [fileKey]: formatOpenScienceError(err) }));
    } finally {
      if (gen === fileResolveGenRef.current) {
        delete downloadingFileKeysRef.current[fileKey];
        if (isMountedRef.current) {
          setDownloadingFileKeys((prev) => ({ ...prev, [fileKey]: false }));
        }
      }
    }
  };

  const handleMaterializeOwid = async (hit: OpenScienceDatasetHit, slug: string) => {
    if (owidSavingIdsRef.current[hit.id]) return;
    const gen = fileResolveGenRef.current;
    owidSavingIdsRef.current[hit.id] = true;
    setOwidSavingIds((prev) => ({ ...prev, [hit.id]: true }));
    setOwidErrorById((prev) => {
      const next = { ...prev };
      delete next[hit.id];
      return next;
    });
    try {
      const saved = await downloadOwidToWorkspace(
        slug,
        effectiveWorkspaceId ? { workspaceId: effectiveWorkspaceId } : undefined,
        invoker,
      );
      if (!isMountedRef.current || gen !== fileResolveGenRef.current) return;
      setOwidSavedById((prev) => ({ ...prev, [hit.id]: saved }));
    } catch (err) {
      if (!isMountedRef.current || gen !== fileResolveGenRef.current) return;
      setOwidErrorById((prev) => ({ ...prev, [hit.id]: formatOpenScienceError(err) }));
    } finally {
      if (gen === fileResolveGenRef.current) {
        delete owidSavingIdsRef.current[hit.id];
        if (isMountedRef.current) {
          setOwidSavingIds((prev) => ({ ...prev, [hit.id]: false }));
        }
      }
    }
  };

  const handleOverlayArcgisLayer = async (hit: OpenScienceDatasetHit, layerId: string) => {
    if (!validBbox || arcgisOverlayLoadingIdsRef.current[hit.id]) return;
    const gen = fileResolveGenRef.current;
    arcgisOverlayLoadingIdsRef.current[hit.id] = true;
    setArcgisOverlayLoadingIds((prev) => ({ ...prev, [hit.id]: true }));
    setArcgisOverlayErrorById((prev) => {
      const next = { ...prev };
      delete next[hit.id];
      return next;
    });
    try {
      const res = await queryArcgisLayer(
        {
          layer_id: layerId,
          bbox: validBbox,
          save_to_workspace: true,
          ...(effectiveWorkspaceId ? { workspace_id: effectiveWorkspaceId } : {}),
        },
        invoker,
      );
      if (!isMountedRef.current || gen !== fileResolveGenRef.current) return;
      const hash = shortOverlayHash(`${res.layer_id}:${validBbox.join(",")}`);
      const color = res.default_style?.color || MAP_GENERAL_FOOTPRINT_COLOR;
      onRegisterLayer(
        mapWorkspaceId,
        {
          id: `os-arcgis:${res.layer_id}:${hash}`,
          origin: "open_science",
          renderKind: "geojson_vector",
          title: res.display_name || hit.title,
          subtitle: res.publisher || hit.publisher || undefined,
          bbox: validBbox,
          pinned: false,
          removable: true,
          reorderable: true,
          swipeEligible: false,
          payload: {
            renderKind: "geojson_vector",
            data: res.feature_collection,
            featureCount: res.feature_count,
          },
          style: {
            opacity: 1,
            visible: true,
            blendMode: "normal",
            strokeColor: color,
            strokeWidth: res.default_style?.width ?? 2,
            fillColor: color,
            pointRadius: res.default_style?.radius ?? 4,
          },
          provenance: {
            datasetId: res.layer_id,
            ...(res.workspace_relative_path ? { filePath: res.workspace_relative_path } : {}),
          },
          metadata: {
            source: "arcgis_feature",
            layerId: res.layer_id,
            featureCount: res.feature_count,
            vertexCount: res.vertex_count,
            truncated: res.truncated,
            truncationReason: res.truncation_reason ?? null,
            attribution: res.publisher,
            workspaceRelativePath: res.workspace_relative_path ?? null,
          },
        },
        { autoZoom: false, placeOnTop: true },
      );
      setArcgisOverlayById((prev) => ({ ...prev, [hit.id]: res }));
    } catch (err) {
      if (!isMountedRef.current || gen !== fileResolveGenRef.current) return;
      setArcgisOverlayErrorById((prev) => ({ ...prev, [hit.id]: formatOpenScienceError(err) }));
    } finally {
      if (gen === fileResolveGenRef.current) {
        delete arcgisOverlayLoadingIdsRef.current[hit.id];
        if (isMountedRef.current) {
          setArcgisOverlayLoadingIds((prev) => ({ ...prev, [hit.id]: false }));
        }
      }
    }
  };

  const canSubmit =
    (query.trim().length > 0 ||
      (useAoiBbox && Boolean(validBbox)) ||
      selectedFormats.length > 0) &&
    !loading;

  return (
    <div
      data-testid="open-science-discovery-panel"
      className="flex-1 min-w-0 flex flex-col bg-sp-surface overflow-hidden"
    >
      {/* Header + Search Controls */}
      <div className="shrink-0 border-b border-sp-line bg-sp-surface-muted/60 p-3 flex flex-col gap-2.5">
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0">
            <h3 className="text-sm font-semibold text-sp-text m-0 leading-snug">
              {t("panels.catalogModal.openScienceTitle")}
            </h3>
            <p className="text-xs text-sp-text-muted m-0 mt-0.5">
              {t("panels.catalogModal.openScienceSubtitle")}
            </p>
          </div>
          <button
            type="button"
            data-testid="open-science-browse-stac-btn"
            disabled={loading}
            onClick={() => void handleBrowseStacIndex()}
            className="h-7 px-2.5 rounded-[8px] border border-sp-line bg-sp-surface text-xs font-medium text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-50 cursor-pointer shrink-0 inline-flex items-center gap-1.5 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
          >
            <Globe className="h-3.5 w-3.5" />
            <span>{t("panels.catalogModal.openScienceBrowseStacBtn")}</span>
          </button>
        </div>

        {/* Query Form */}
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void runSearch();
          }}
          className="flex items-center gap-2"
        >
          <div className="relative flex-1 min-w-0">
            <Search className="h-3.5 w-3.5 text-sp-text-muted absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
            <input
              type="text"
              data-testid="open-science-query-input"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                  e.stopPropagation();
                }
              }}
              placeholder={t("panels.catalogModal.openScienceSearchPlaceholder")}
              className="w-full h-8 pl-8 pr-2.5 rounded-[8px] border border-sp-line bg-sp-surface text-xs text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
            />
          </div>
          <button
            type="submit"
            data-testid="open-science-search-submit-btn"
            disabled={!canSubmit}
            className="h-8 px-3.5 rounded-[8px] bg-sp-accent-fill text-sp-accent-ink text-xs font-medium hover:opacity-90 disabled:opacity-40 cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
          >
            {loading
              ? t("panels.catalogModal.openScienceSearchingBtn")
              : t("panels.catalogModal.openScienceSearchBtn")}
          </button>
        </form>

        {/* Source Chips + AOI Bbox Toggle */}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            {ALL_OPEN_SCIENCE_SOURCES.map((src) => {
              const active = selectedSources.includes(src);
              return (
                <button
                  key={src}
                  type="button"
                  data-testid={`open-science-source-chip-${src}`}
                  aria-pressed={active}
                  onClick={() => toggleSource(src)}
                  className={cn(
                    "h-6 px-2.5 text-xs rounded-full border transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                    active
                      ? "bg-sp-selected border-sp-text text-sp-text font-medium"
                      : "bg-sp-surface border-sp-line text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
                  )}
                >
                  {getSourceLabel(src)}
                </button>
              );
            })}
          </div>

          <button
            type="button"
            data-testid="open-science-bbox-toggle"
            disabled={!validBbox}
            aria-pressed={useAoiBbox && Boolean(validBbox)}
            onClick={() => setUseAoiBbox((v) => !v)}
            className={cn(
              "h-6 px-2.5 text-xs rounded-full border inline-flex items-center gap-1 transition-colors outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
              !validBbox
                ? "bg-sp-surface border-sp-line text-sp-text-muted opacity-55 cursor-not-allowed"
                : useAoiBbox
                  ? "bg-sp-selected border-sp-text text-sp-text font-medium cursor-pointer"
                  : "bg-sp-surface border-sp-line text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
            )}
          >
            <MapPin className="h-3 w-3 shrink-0" />
            <span>
              {validBbox
                ? t("panels.catalogModal.openScienceUseAoiBbox")
                : t("panels.catalogModal.openScienceNoAoiHint")}
            </span>
          </button>
        </div>

        {/* Resource Format Filter Chips */}
        <div
          data-testid="open-science-format-filters"
          className="flex flex-wrap items-center gap-1.5 text-xs"
        >
          <span className="text-xs text-sp-text-muted shrink-0">
            {t("panels.catalogModal.openScienceFormatFilterLabel")}:
          </span>
          {RESOURCE_FORMAT_FILTERS.map((fmt) => {
            const active = selectedFormats.includes(fmt);
            return (
              <button
                key={fmt}
                type="button"
                data-testid={`open-science-format-chip-${fmt}`}
                aria-pressed={active}
                onClick={() => toggleFormatFilter(fmt)}
                className={cn(
                  "h-6 px-2 text-xs rounded-full border transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                  active
                    ? "bg-sp-selected border-sp-text text-sp-text font-medium"
                    : "bg-sp-surface border-sp-line text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
                )}
              >
                {fmt}
              </button>
            );
          })}
        </div>

        {/* Per-source status strip */}
        {response && response.per_source_status.length > 0 && (
          <div
            data-testid="open-science-source-status-strip"
            className="flex flex-wrap items-center justify-between gap-2 pt-1 border-t border-sp-line/70 text-xs text-sp-text-muted"
          >
            <div className="flex flex-wrap items-center gap-1.5">
              {response.per_source_status.map((st) => (
                <span
                  key={st.source}
                  className={cn(
                    "px-2 py-0.5 rounded-full border text-xs",
                    st.ok
                      ? "border-sp-line bg-sp-surface text-sp-text-secondary"
                      : "border-sp-line bg-sp-warning-bg text-sp-warning-text"
                  )}
                  title={st.error ?? undefined}
                >
                  {st.ok
                    ? t("panels.catalogModal.openScienceSourceOk", {
                        name: getSourceLabel(st.source),
                        count: st.hit_count,
                      })
                    : t("panels.catalogModal.openScienceSourceFailed", {
                        name: getSourceLabel(st.source),
                      })}
                </span>
              ))}
            </div>
            <span
              data-testid="open-science-hits-summary"
              className="tabular-nums font-medium text-sp-text-secondary"
            >
              {(() => {
                const totalSourceHits = response.per_source_status.reduce(
                  (sum, st) => sum + (st.ok ? st.hit_count : 0),
                  0
                );
                return totalSourceHits > response.hits.length
                  ? t("panels.catalogModal.openScienceHitsCountCapped", {
                      shown: response.hits.length,
                      total: totalSourceHits,
                    })
                  : t("panels.catalogModal.openScienceHitsCount", {
                      count: response.hits.length,
                    });
              })()}
            </span>
          </div>
        )}
      </div>

      {/* Results Area */}
      <div className="flex-1 min-h-0 overflow-y-auto p-3 flex flex-col gap-2">
        {error ? (
          <div
            data-testid="open-science-error-state"
            className="m-auto max-w-md rounded-[12px] border border-sp-line bg-sp-surface-muted p-4 flex flex-col items-center text-center gap-2"
          >
            <AlertCircle className="h-5 w-5 text-sp-warning-text" />
            <div className="text-xs font-semibold text-sp-text">
              {t("panels.catalogModal.openScienceErrorTitle")}
            </div>
            <p className="text-xs text-sp-text-secondary m-0 break-words">{error}</p>
            <button
              type="button"
              data-testid="open-science-retry-btn"
              onClick={() => void runSearch()}
              className="mt-1 h-7 px-3 rounded-[8px] border border-sp-line bg-sp-surface text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer inline-flex items-center gap-1.5 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
            >
              <RefreshCw className="h-3 w-3" />
              <span>{t("panels.catalogModal.openScienceRetryBtn")}</span>
            </button>
          </div>
        ) : !hasSearched ? (
          <div
            data-testid="open-science-prompt-state"
            className="m-auto max-w-md px-4 py-8 flex flex-col items-center text-center gap-2"
          >
            <Globe className="h-6 w-6 text-sp-text-muted" />
            <div className="text-xs font-semibold text-sp-text">
              {t("panels.catalogModal.openSciencePromptTitle")}
            </div>
            <p className="text-xs text-sp-text-muted m-0 leading-relaxed">
              {t("panels.catalogModal.openSciencePromptDesc")}
            </p>
          </div>
        ) : loading ? (
          <div className="m-auto text-xs text-sp-text-muted py-10">
            {t("panels.catalogModal.openScienceSearchingBtn")}
          </div>
        ) : !response || response.hits.length === 0 ? (
          <div
            data-testid="open-science-empty-state"
            className="m-auto max-w-md px-4 py-8 flex flex-col items-center text-center gap-2"
          >
            <div className="text-xs font-semibold text-sp-text">
              {t("panels.catalogModal.openScienceEmptyTitle")}
            </div>
            <p className="text-xs text-sp-text-muted m-0 leading-relaxed">
              {t("panels.catalogModal.openScienceEmptyDesc")}
            </p>
          </div>
        ) : (
          response.hits.map((hit) => {
            const isExpanded = Boolean(expandedHitIds[hit.id]);
            const isLoadingFiles = Boolean(loadingFilesIds[hit.id]);
            const filesList = hit.files_loaded
              ? hit.files
              : (resolvedFilesById[hit.id] ?? []);
            const filesError = filesErrorById[hit.id];
            const sizeLabel = formatByteSize(hit.total_size_bytes);
            const safeLandingUrl = sanitizeOpenScienceHttpsUrl(hit.landing_url);
            const canResolveFiles =
              hit.source === "zenodo" ||
              hit.source === "figshare" ||
              (hit.source === "datacite" && isResolvableDataCiteHit(hit)) ||
              Boolean(hit.files_loaded) ||
              (hit.file_count ?? 0) > 0;
            const isDoiCopied = copiedDoiId === hit.id;
            const doiCopyLabel = isDoiCopied
              ? t("panels.catalogModal.openScienceCopiedDoi")
              : t("panels.catalogModal.openScienceCopyDoi");

            const sourceLabel = getSourceLabel(hit.source);
            const owidSlug = extractOwidSlug(hit);
            const arcgisLayerId = extractArcgisLayerId(hit);
            const isOwidSaving = Boolean(owidSavingIds[hit.id]);
            const owidSaved = owidSavedById[hit.id];
            const owidErr = owidErrorById[hit.id];
            const isArcgisOverlaying = Boolean(arcgisOverlayLoadingIds[hit.id]);
            const arcgisOverlayRes = arcgisOverlayById[hit.id];
            const arcgisOverlayErr = arcgisOverlayErrorById[hit.id];
            const trimmedPublisher = hit.publisher?.trim() ?? "";
            const showPublisher =
              trimmedPublisher.length > 0 &&
              trimmedPublisher.toLowerCase() !== sourceLabel.toLowerCase() &&
              trimmedPublisher.toLowerCase() !== hit.source.toLowerCase();
            const rawLicense = hit.license?.trim() ?? "";
            const displayLicense =
              rawLicense.length > 0 && /^(cc|mit|gpl|lgpl|agpl|bsd|mpl|isc|ogl|odc|pddl|apache)[-0-9a-z.+]*$/i.test(rawLicense)
                ? rawLicense.toUpperCase()
                : rawLicense;

            return (
              <div
                key={`${hit.source}-${hit.id}`}
                data-testid={`open-science-hit-${hit.id}`}
                className="rounded-[10px] border border-sp-line bg-sp-surface p-3 flex flex-col gap-2"
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5 mb-1">
                      <span className="px-2 py-0.5 rounded-full border border-sp-line bg-sp-surface-muted text-xs font-medium text-sp-text-secondary">
                        {sourceLabel}
                      </span>
                      {hit.publication_year && (
                        <span className="text-xs text-sp-text-muted tabular-nums">
                          {hit.publication_year}
                        </span>
                      )}
                      {showPublisher && (
                        <span className="text-xs text-sp-text-muted truncate max-w-[200px]">
                          · {trimmedPublisher}
                        </span>
                      )}
                      {displayLicense && (
                        <span className="px-1.5 py-0.5 rounded border border-sp-line bg-sp-surface text-xs text-sp-text-secondary">
                          {displayLicense}
                        </span>
                      )}
                      {hit.vertical_datum && (
                        <span className="px-1.5 py-0.5 rounded border border-sp-line bg-sp-surface-muted text-xs font-medium text-sp-text">
                          {hit.vertical_datum}
                        </span>
                      )}
                      {typeof hit.overlap_ratio === "number" &&
                        Number.isFinite(hit.overlap_ratio) &&
                        hit.overlap_ratio > 0 && (
                          <span className="px-1.5 py-0.5 rounded border border-sp-line bg-sp-surface-muted text-xs text-sp-text-secondary tabular-nums">
                            {t("panels.catalogModal.openScienceOverlapBadge", {
                              pct: Math.round(Math.min(1, Math.max(0, hit.overlap_ratio)) * 100),
                            })}
                          </span>
                        )}
                    </div>
                    <div className="text-xs font-semibold text-sp-text leading-snug break-words">
                      {hit.title}
                    </div>
                  </div>

                  {safeLandingUrl && (
                    <button
                      type="button"
                      data-testid={`open-science-landing-${hit.id}`}
                      onClick={() => {
                        void openExternalUrl(safeLandingUrl).catch(() => {});
                      }}
                      className="h-7 px-2 rounded-[6px] border border-sp-line bg-sp-surface-muted text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer shrink-0 inline-flex items-center gap-1 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                    >
                      <ExternalLink className="h-3 w-3" />
                      <span>{t("panels.catalogModal.openScienceOpenLanding")}</span>
                    </button>
                  )}
                </div>

                {hit.description && (
                  <p className="text-xs text-sp-text-secondary m-0 line-clamp-2 leading-relaxed">
                    {hit.description}
                  </p>
                )}

                {hit.units && hit.units.length > 0 && (
                  <div className="text-xs text-sp-text-muted">
                    {t("panels.catalogModal.openScienceUnitsLabel", {
                      units: hit.units.join(", "),
                    })}
                  </div>
                )}

                {hit.citation_text && (
                  <div className="text-xs text-sp-text-muted line-clamp-2">
                    {t("panels.catalogModal.openScienceCitationLabel", {
                      citation: hit.citation_text,
                    })}
                  </div>
                )}

                {/* Metadata + Actions Row */}
                <div className="flex flex-wrap items-center justify-between gap-2 pt-1 border-t border-sp-line/60 text-xs">
                  <div className="flex flex-wrap items-center gap-2 min-w-0">
                    {hit.doi && (
                      <button
                        type="button"
                        data-testid={`open-science-copy-doi-${hit.id}`}
                        onClick={() => handleCopyDoi(hit)}
                        className="inline-flex items-center gap-1 font-mono text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary rounded px-1"
                        title={doiCopyLabel}
                        aria-label={doiCopyLabel}
                      >
                        <span className="truncate max-w-[220px]">DOI: {hit.doi}</span>
                        {isDoiCopied ? (
                          <>
                            <Check className="h-3 w-3 text-sp-success-text shrink-0" />
                            <span className="font-sans text-sp-success-text">{doiCopyLabel}</span>
                          </>
                        ) : (
                          <Copy className="h-3 w-3 shrink-0" />
                        )}
                      </button>
                    )}
                    {typeof hit.file_count === "number" && (
                      <span className="text-xs text-sp-text-muted tabular-nums">
                        {t("panels.catalogModal.openScienceFileCount", { count: hit.file_count })}
                        {sizeLabel ? ` · ${sizeLabel}` : ""}
                      </span>
                    )}
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    {owidSlug && (
                      <button
                        type="button"
                        data-testid={`open-science-owid-materialize-${hit.id}`}
                        disabled={isOwidSaving}
                        onClick={() => void handleMaterializeOwid(hit, owidSlug)}
                        className="h-6 px-2 rounded-[6px] border border-sp-line bg-sp-surface text-xs font-medium text-sp-text-secondary hover:bg-sp-selected hover:text-sp-text disabled:opacity-50 cursor-pointer inline-flex items-center gap-1 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                      >
                        {isOwidSaving ? (
                          <Loader2 className="h-3 w-3 animate-spin shrink-0" />
                        ) : (
                          <Download className="h-3 w-3 shrink-0" />
                        )}
                        <span>
                          {isOwidSaving
                            ? t("panels.catalogModal.openScienceOwidSavingBtn")
                            : t("panels.catalogModal.openScienceOwidSaveBtn")}
                        </span>
                      </button>
                    )}

                    {arcgisLayerId && (
                      <button
                        type="button"
                        data-testid={`open-science-arcgis-overlay-${hit.id}`}
                        disabled={!validBbox || isArcgisOverlaying}
                        title={
                          !validBbox
                            ? t("panels.catalogModal.openScienceArcgisOverlayNeedAoi")
                            : undefined
                        }
                        onClick={() => void handleOverlayArcgisLayer(hit, arcgisLayerId)}
                        className="h-6 px-2 rounded-[6px] border border-sp-line bg-sp-surface text-xs font-medium text-sp-text-secondary hover:bg-sp-selected hover:text-sp-text disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer inline-flex items-center gap-1 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                      >
                        {isArcgisOverlaying ? (
                          <Loader2 className="h-3 w-3 animate-spin shrink-0" />
                        ) : (
                          <Layers className="h-3 w-3 shrink-0" />
                        )}
                        <span>
                          {isArcgisOverlaying
                            ? t("panels.catalogModal.openScienceArcgisOverlayingBtn")
                            : t("panels.catalogModal.openScienceArcgisOverlayBtn")}
                        </span>
                      </button>
                    )}

                    {canResolveFiles && (
                      <button
                        type="button"
                        data-testid={`open-science-files-toggle-${hit.id}`}
                        onClick={() => void handleToggleFiles(hit)}
                        className="h-6 px-2 rounded-[6px] border border-sp-line bg-sp-surface text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer inline-flex items-center gap-1 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                      >
                        <FileText className="h-3 w-3" />
                        <span>
                          {isExpanded
                            ? t("panels.catalogModal.openScienceHideFiles")
                            : t("panels.catalogModal.openScienceExpandFiles")}
                        </span>
                        {isExpanded ? (
                          <ChevronUp className="h-3 w-3" />
                        ) : (
                          <ChevronDown className="h-3 w-3" />
                        )}
                      </button>
                    )}
                  </div>
                </div>

                {/* OWID Materialization Result */}
                {owidSaved && (
                  <div
                    data-testid={`open-science-owid-saved-${hit.id}`}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-[6px] border border-sp-line bg-sp-success-bg px-2 py-1 text-xs text-sp-success-text"
                  >
                    <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                      <span className="inline-flex shrink-0 items-center gap-1 rounded-full border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs font-medium text-sp-success-text">
                        <ShieldCheck className="h-3 w-3 shrink-0" />
                        {t("panels.catalogModal.openScienceOwidSavedBadge")}
                      </span>
                      <span
                        className="truncate font-mono text-xs"
                        title={owidSaved.csv_saved_path}
                      >
                        {owidSaved.csv_relative_path}
                      </span>
                      <span
                        className="truncate font-mono text-xs opacity-80"
                        title={owidSaved.meta_saved_path}
                      >
                        + {owidSaved.meta_relative_path}
                      </span>
                    </div>
                    <button
                      type="button"
                      data-testid={`open-science-owid-open-folder-${hit.id}`}
                      onClick={() => {
                        void revealLocalFile(owidSaved.csv_saved_path).catch(() => {});
                      }}
                      className="inline-flex shrink-0 items-center gap-1 rounded border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                    >
                      <FolderOpen className="h-3 w-3 shrink-0" />
                      <span>{t("panels.catalogModal.openScienceOpenInFolder")}</span>
                    </button>
                  </div>
                )}

                {owidErr && (
                  <div
                    data-testid={`open-science-owid-error-${hit.id}`}
                    className="rounded-[6px] border border-sp-line bg-sp-warning-bg px-2 py-1 text-xs text-sp-warning-text break-words"
                  >
                    {owidErr}
                  </div>
                )}

                {/* ArcGIS MapLibre Overlay Result + Truncation Badge */}
                {arcgisOverlayRes && (
                  <div
                    data-testid={`open-science-arcgis-status-${hit.id}`}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-[6px] border border-sp-line bg-sp-surface-muted px-2 py-1 text-xs text-sp-text-secondary"
                  >
                    <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                      <span className="tabular-nums font-medium text-sp-text">
                        {t("panels.catalogModal.openScienceArcgisOverlayAdded", {
                          features: arcgisOverlayRes.feature_count,
                          vertices: arcgisOverlayRes.vertex_count,
                        })}
                      </span>
                      {arcgisOverlayRes.truncated && (
                        <span
                          data-testid={`open-science-arcgis-truncated-${hit.id}`}
                          title={arcgisOverlayRes.truncation_reason ?? undefined}
                          className="inline-flex items-center gap-1 rounded-full border border-sp-line bg-sp-warning-bg px-1.5 py-0.5 text-xs font-medium text-sp-warning-text"
                        >
                          <AlertTriangle className="h-3 w-3 shrink-0" />
                          <span>{t("panels.catalogModal.openScienceTruncatedBadge")}</span>
                        </span>
                      )}
                      {arcgisOverlayRes.workspace_relative_path && (
                        <span className="truncate font-mono text-xs text-sp-text-muted">
                          {arcgisOverlayRes.workspace_relative_path}
                        </span>
                      )}
                    </div>
                  </div>
                )}

                {arcgisOverlayErr && (
                  <div
                    data-testid={`open-science-arcgis-error-${hit.id}`}
                    className="rounded-[6px] border border-sp-line bg-sp-warning-bg px-2 py-1 text-xs text-sp-warning-text break-words"
                  >
                    {arcgisOverlayErr}
                  </div>
                )}

                {/* Lazy File Manifest */}
                {isExpanded && (
                  <div
                    data-testid={`open-science-files-list-${hit.id}`}
                    className="rounded-[8px] border border-sp-line bg-sp-surface-muted p-2 flex flex-col gap-1 text-xs"
                  >
                    {isLoadingFiles ? (
                      <div className="text-xs text-sp-text-muted py-1">
                        {t("panels.catalogModal.openScienceLoadingFiles")}
                      </div>
                    ) : filesError ? (
                      <div className="text-xs text-sp-warning-text py-1 break-words">
                        {filesError}
                      </div>
                    ) : filesList.length === 0 ? (
                      <div className="text-xs text-sp-text-muted py-1">
                        {t("panels.catalogModal.openScienceNoFiles")}
                      </div>
                    ) : (
                      filesList.map((file, fileIdx) => {
                        const fSize = formatByteSize(file.size_bytes);
                        const safeDownloadUrl = sanitizeOpenScienceHttpsUrl(file.download_url);
                        const fileKey = `${hit.id}::${fileIdx}`;
                        const isDownloading = Boolean(downloadingFileKeys[fileKey]);
                        const savedFile = downloadedFilesByKey[fileKey];
                        const fileDownloadErr = downloadErrorByKey[fileKey];
                        return (
                          <div
                            key={`${file.name}-${file.download_url}-${fileIdx}`}
                            className="flex flex-col gap-1 py-1 px-1.5 rounded hover:bg-sp-hover"
                          >
                            <div className="flex items-center justify-between gap-2">
                              <span className="font-mono text-xs text-sp-text truncate flex-1">
                                {file.name}
                              </span>
                              <div className="flex items-center gap-1.5 shrink-0">
                                {fSize && (
                                  <span className="text-xs text-sp-text-muted tabular-nums">
                                    {fSize}
                                  </span>
                                )}
                                {safeDownloadUrl && (
                                  <>
                                    <button
                                      type="button"
                                      data-testid={`open-science-file-project-download-${hit.id}-${fileIdx}`}
                                      disabled={isDownloading}
                                      onClick={() => {
                                        void handleDownloadFileToProject(
                                          hit,
                                          file,
                                          fileIdx,
                                          safeDownloadUrl,
                                        );
                                      }}
                                      className="h-6 px-2 rounded-[6px] border border-sp-line bg-sp-surface text-xs font-medium text-sp-text-secondary hover:bg-sp-selected hover:text-sp-text disabled:opacity-50 cursor-pointer inline-flex items-center gap-1 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                                    >
                                      {isDownloading ? (
                                        <Loader2 className="h-3 w-3 animate-spin shrink-0" />
                                      ) : (
                                        <Download className="h-3 w-3 shrink-0" />
                                      )}
                                      <span>
                                        {isDownloading
                                          ? t("panels.catalogModal.openScienceDownloadingBtn")
                                          : t("panels.catalogModal.openScienceDownloadToProjectBtn")}
                                      </span>
                                    </button>
                                    <button
                                      type="button"
                                      data-testid={`open-science-file-download-${hit.id}-${fileIdx}`}
                                      title={t("panels.catalogModal.openScienceOpenExternalAria")}
                                      aria-label={t("panels.catalogModal.openScienceOpenExternalAria")}
                                      onClick={() => {
                                        void openExternalUrl(safeDownloadUrl).catch(() => {});
                                      }}
                                      className="h-6 w-6 inline-flex items-center justify-center text-xs text-sp-text-secondary hover:text-sp-text cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary rounded"
                                    >
                                      <ExternalLink className="h-3 w-3" />
                                    </button>
                                  </>
                                )}
                              </div>
                            </div>

                            {savedFile && (
                              <div
                                data-testid={`open-science-file-saved-${hit.id}-${fileIdx}`}
                                className="flex flex-wrap items-center justify-between gap-2 rounded-[6px] border border-sp-line bg-sp-success-bg px-2 py-1 text-xs text-sp-success-text"
                              >
                                <div className="flex min-w-0 items-center gap-1.5">
                                  <span
                                    data-testid={`open-science-file-checksum-pill-${hit.id}-${fileIdx}`}
                                    className="inline-flex shrink-0 items-center gap-1 rounded-full border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs font-medium text-sp-success-text"
                                  >
                                    <ShieldCheck className="h-3 w-3 shrink-0" />
                                    {savedFile.checksum_status === "verified_sha256"
                                      ? t("panels.catalogModal.openScienceChecksumSha256")
                                      : savedFile.checksum_status === "verified_md5"
                                        ? t("panels.catalogModal.openScienceChecksumMd5")
                                        : t("panels.catalogModal.openScienceChecksumUnverified")}
                                  </span>
                                  <span
                                    className="truncate font-mono text-xs"
                                    title={savedFile.saved_path}
                                  >
                                    {savedFile.relative_path}
                                  </span>
                                </div>
                                <button
                                  type="button"
                                  data-testid={`open-science-file-open-folder-${hit.id}-${fileIdx}`}
                                  onClick={() => {
                                    void revealLocalFile(savedFile.saved_path)
                                      .then((res) => {
                                        if (!isMountedRef.current) return;
                                        if (!res.ok && res.error) {
                                          setDownloadErrorByKey((prev) => ({
                                            ...prev,
                                            [fileKey]: res.error ?? formatOpenScienceError(res),
                                          }));
                                        }
                                      })
                                      .catch((err) => {
                                        if (!isMountedRef.current) return;
                                        setDownloadErrorByKey((prev) => ({
                                          ...prev,
                                          [fileKey]: formatOpenScienceError(err),
                                        }));
                                      });
                                  }}
                                  className="inline-flex shrink-0 items-center gap-1 rounded border border-sp-line bg-sp-surface px-1.5 py-0.5 text-xs font-medium text-sp-text hover:bg-sp-hover cursor-pointer"
                                >
                                  <FolderOpen className="h-3 w-3 shrink-0" />
                                  <span>{t("panels.catalogModal.openScienceOpenInFolder")}</span>
                                </button>
                              </div>
                            )}

                            {fileDownloadErr && (
                              <div
                                data-testid={`open-science-file-download-error-${hit.id}-${fileIdx}`}
                                className="rounded-[6px] border border-sp-line bg-sp-warning-bg px-2 py-1 text-xs text-sp-warning-text break-words"
                              >
                                {fileDownloadErr}
                              </div>
                            )}
                          </div>
                        );
                      })
                    )}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
