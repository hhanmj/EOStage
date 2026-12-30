import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle, Bookmark, History, Layers, Loader2, Plus, RotateCcw, Search, ShieldCheck, Trash2, X } from "lucide-react";
import { useI18n, type t as I18nTranslateFn } from "@/i18n";
import { cn } from "@/lib/utils";
import type { AdminBoundary, AdminBoundaryResult, ApiError, Bbox, Json, NormalizedAoiGeometryResult } from "@/lib/bridge";
import { searchAdminBoundaries, resolveAdminBoundary, normalizeMergedAoiGeometry } from "@/lib/bridge";
import { formatBridgeErrorValue } from "@/lib/bridgeErrorFormat";
import { canonicalAdministrativeAoiGeometry } from "@/lib/administrativeAoiGeometry";
import { createLatestResultGate } from "@/shell/api/latestResultGate";
import { AdminBoundaryModal } from "./AdminBoundaryModal";
import { useDelayedFlag } from "@/hooks/useLoadingPrimitives";
import { EmptyState } from "@/components/ui/EmptyState";
import {
  getAoiBookmarks,
  saveAoiBookmark,
  removeAoiBookmark,
  getAoiSearchHistory,
  saveAoiSearchHistory,
  removeAoiSearchHistoryItem,
  clearAoiSearchHistory,
  areAoiGeometriesEquivalent,
  buildMergeFeatureCollection,
  mergeAoiRegions,
  resolveAdminBoundaryAuthority,
  type AoiBookmarkItem,
  type AoiHistoryItem,
  type MergeableRegionItem,
} from "@/lib/aoiBookmarksAndMerge";

export type WorkingAoiSnapshot = {
  bbox: Bbox | null;
  geometry: Record<string, unknown> | null;
  label: string;
};

type BoundaryServices = {
  search: (query: string, limit: number) => Promise<AdminBoundaryResult>;
  resolve: (candidate: AdminBoundary) => Promise<AdminBoundary | ApiError>;
  normalize?: (geojson: Json, fallbackGeometry?: Record<string, unknown> | null) => Promise<NormalizedAoiGeometryResult>;
};

type ResolveGeometryResult =
  | { ok: true; geometry: Record<string, unknown> }
  | { ok: false; kind: "no_polygon" }
  | { ok: false; kind: "error"; message: string };

const defaultBoundaryServices: BoundaryServices = {
  search: (query, limit) => searchAdminBoundaries(query, "", "", "", limit),
  resolve: resolveAdminBoundary,
  normalize: normalizeMergedAoiGeometry,
};

function formatCandidateAdminLevel(levelRaw: string | null | undefined): string {
  const level = levelRaw?.trim() || "";
  if (!level) return "";
  if (level.toLowerCase() === "administrative" || level.toLowerCase() === "boundary") {
    return "";
  }
  return level;
}

function formatAuthorityBadgeDisplay(
  badgeZh: string,
  sourceKey: string,
  t: typeof I18nTranslateFn,
): string {
  const lower = `${sourceKey} ${badgeZh}`.toLowerCase();
  if (lower.includes("nominatim") || lower.includes("osm") || lower.includes("openstreetmap")) {
    return t("mapWorkbench.admin.authorityOsm");
  }
  if (lower.includes("datav")) {
    return t("mapWorkbench.admin.authorityDatav");
  }
  return badgeZh;
}

export function adminBoundaryFullPath(candidate: AdminBoundary): string {
  const path = (candidate.display_name || candidate.label)
    .split(",")
    .map((part) => part.trim())
    .filter(Boolean)
    .join(" · ");
  const level = formatCandidateAdminLevel(candidate.admin_level);
  return level && !path.endsWith(` · ${level}`) && path !== level ? `${path} · ${level}` : path;
}

export function AdminRegionSearch({
  workingAoi,
  workingGeometry,
  aoiLabel,
  areaText,
  onReplaceAoi,
  onPreviewGeometry,
  onOpenAdminModal,
  errorResetRevision = 0,
  services = defaultBoundaryServices,
}: {
  workingAoi: Bbox | null;
  workingGeometry: Record<string, unknown> | null;
  aoiLabel: string;
  areaText: string;
  onReplaceAoi: (
    geometry: Record<string, unknown> | null,
    displayName: string,
    bbox: [number, number, number, number] | null,
  ) => Promise<void>;
  onPreviewGeometry: (geometry: Record<string, unknown> | null) => void;
  onOpenAdminModal?: () => void;
  errorResetRevision?: number;
  services?: BoundaryServices;
}) {
  const { t } = useI18n();
  const displayValue = workingAoi ? aoiLabel : "";
  const [draft, setDraft] = useState<string | null>(null);
  const [candidates, setCandidates] = useState<AdminBoundary[]>([]);
  const [loading, setLoading] = useState(false);
  const [applyingKey, setApplyingKey] = useState<string | null>(null);
  const showSearchingSpinner = useDelayedFlag(loading || applyingKey !== null);
  const [error, setError] = useState(null as string | null);
  const [undo, setUndo] = useState<WorkingAoiSnapshot | null>(null);
  const [notice, setNotice] = useState<"replaced" | "restored" | "bookmarked" | null>(null);
  const [adminModalOpen, setAdminModalOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);

  // 范围收藏夹、检索历史与多区域合并篮状态
  const [bookmarksOpen, setBookmarksOpen] = useState(false);
  const [bookmarks, setBookmarks] = useState<AoiBookmarkItem[]>(() => getAoiBookmarks());
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyList, setHistoryList] = useState<AoiHistoryItem[]>(() => getAoiSearchHistory());
  const [mergeBasket, setMergeBasket] = useState<MergeableRegionItem[]>([]);

  const queryCache = useRef(new Map<string, AdminBoundaryResult>());
  const geometryCache = useRef(new Map<string, Promise<ResolveGeometryResult>>());
  const searchGate = useMemo(createLatestResultGate, []);
  const previewGate = useMemo(createLatestResultGate, []);
  const composing = useRef(false);
  const applyVersionRef = useRef(0);
  const applyingOwnerRef = useRef(0);
  const applyingKeyRef = useRef<string | null>(null);
  const dropdownSessionRef = useRef(0);
  const searchSessionRef = useRef(0);
  const errorEpochRef = useRef(0);
  const mounted = useRef(true);
  const lastErrorResetRef = useRef(errorResetRevision);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const setApplyingKeySynced = useCallback((next: string | null) => {
    applyingKeyRef.current = next;
    setApplyingKey(next);
  }, []);
  const cancelPendingSearch = useCallback(() => {
    if (timer.current) {
      clearTimeout(timer.current);
      timer.current = null;
    }
    searchSessionRef.current += 1;
    setLoading(false);
    void searchGate.run(async () => null, () => {});
  }, [searchGate]);
  const dismissError = useCallback(() => {
    errorEpochRef.current += 1;
    setError(null);
  }, []);
  const onPreviewGeometryRef = useRef(onPreviewGeometry);
  onPreviewGeometryRef.current = onPreviewGeometry;
  const currentSnapshot = useRef<WorkingAoiSnapshot>({ bbox: workingAoi, geometry: workingGeometry, label: aoiLabel });
  currentSnapshot.current = { bbox: workingAoi, geometry: workingGeometry, label: aoiLabel };

  const mergeBasketPreviewGeometry = useMemo(
    () => (mergeBasket.length > 0 ? mergeAoiRegions(mergeBasket)?.geometry ?? null : null),
    [mergeBasket],
  );
  const mergeBasketPreviewRef = useRef<Record<string, unknown> | null>(mergeBasketPreviewGeometry);
  mergeBasketPreviewRef.current = mergeBasketPreviewGeometry;

  const clearPreview = useCallback(() => {
    onPreviewGeometryRef.current?.(mergeBasketPreviewRef.current);
    void previewGate.run(async () => mergeBasketPreviewRef.current, (geometry) => {
      if (mounted.current) onPreviewGeometryRef.current?.(geometry);
    });
  }, [previewGate]);

  const invalidateDropdownResolves = useCallback(() => {
    errorEpochRef.current += 1;
    dropdownSessionRef.current += 1;
    if (applyingKeyRef.current !== "merge") {
      applyVersionRef.current += 1;
      if (applyingKeyRef.current !== null) {
        applyingOwnerRef.current += 1;
        setApplyingKeySynced(null);
      }
    }
    clearPreview();
  }, [clearPreview, setApplyingKeySynced]);

  useEffect(() => {
    onPreviewGeometryRef.current?.(mergeBasketPreviewGeometry);
  }, [mergeBasketPreviewGeometry]);

  useEffect(() => {
    if (errorResetRevision !== lastErrorResetRef.current) {
      lastErrorResetRef.current = errorResetRevision;
      applyVersionRef.current += 1;
      dropdownSessionRef.current += 1;
      errorEpochRef.current += 1;
      setError(null);
    }
  }, [errorResetRevision]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      applyVersionRef.current += 1;
      dropdownSessionRef.current += 1;
      searchSessionRef.current += 1;
      errorEpochRef.current += 1;
      if (timer.current) {
        clearTimeout(timer.current);
        timer.current = null;
      }
      onPreviewGeometryRef.current?.(null);
    };
  }, []);

  useEffect(() => {
    if (typeof document === "undefined") return;
    const handleOutsideMouseDown = (event: MouseEvent) => {
      if (adminModalOpen) return;
      const root = rootRef.current;
      if (!root || root.contains(event.target as Node)) return;
      if (candidates.length > 0 || historyOpen || bookmarksOpen || draft !== null) {
        cancelPendingSearch();
        invalidateDropdownResolves();
        setCandidates([]);
        setHistoryOpen(false);
        setBookmarksOpen(false);
        setDraft(null);
      }
    };
    document.addEventListener("mousedown", handleOutsideMouseDown);
    return () => document.removeEventListener("mousedown", handleOutsideMouseDown);
  }, [adminModalOpen, bookmarksOpen, cancelPendingSearch, candidates.length, draft, historyOpen, invalidateDropdownResolves]);

  const runSearch = useCallback(async (value: string) => {
    const query = value.trim();
    invalidateDropdownResolves();
    const searchEpoch = errorEpochRef.current;
    setLoading(Boolean(query));
    setError(null);
    await searchGate.run(async (): Promise<AdminBoundaryResult> => {
      if (!query) return { ok: true, query: "", results: [] };
      const cached = queryCache.current.get(query);
      if (cached) return cached;
      try {
        const result = await services.search(query, 12);
        if (result.ok) {
          queryCache.current.set(query, result);
        }
        return result;
      } catch (reason) {
        return { ok: false, error: reason instanceof Error ? reason.message : t("mapWorkbench.admin.inlineSearchFailed"), code: "ADMIN_BOUNDARY_SEARCH_FAILED" };
      }
    }, (result) => {
      if (!mounted.current) return;
      const filtered = result.ok
        ? result.results.filter((candidate) => {
            const rawGeom = (candidate.geometry ?? candidate.geojson) as Record<string, unknown> | null | undefined;
            if (rawGeom && typeof rawGeom === "object" && rawGeom.type === "Point") {
              return false;
            }
            const idStr = String(candidate.provider_object_id ?? candidate.boundary_id ?? "").toLowerCase();
            if (idStr.startsWith("node:") || idStr.startsWith("node/")) {
              return false;
            }
            return true;
          }).slice(0, 8)
        : [];
      setCandidates(filtered);
      if (searchEpoch === errorEpochRef.current) {
        setError(
          result.ok
            ? null
            : formatBridgeErrorValue(result) || result.error || t("mapWorkbench.admin.inlineSearchFailed"),
        );
      }
      setLoading(false);
    });
  }, [invalidateDropdownResolves, searchGate, services, t]);

  const scheduleSearch = useCallback((value: string, immediate = false) => {
    if (timer.current) {
      clearTimeout(timer.current);
      timer.current = null;
    }
    if (composing.current) return;
    if (immediate) void runSearch(value);
    else {
      const scheduledSession = searchSessionRef.current;
      timer.current = setTimeout(() => {
        timer.current = null;
        if (scheduledSession !== searchSessionRef.current) return;
        void runSearch(value);
      }, 400);
    }
  }, [runSearch]);

  const resolveGeometry = useCallback((candidate: AdminBoundary, forceRefresh = false): Promise<ResolveGeometryResult> => {
    const key = `${candidate.provider || ""}:${candidate.provider_object_id || candidate.boundary_id || candidate.label}`;
    if (forceRefresh) {
      geometryCache.current.delete(key);
    }
    const cached = geometryCache.current.get(key);
    if (cached) return cached;
    let request: Promise<ResolveGeometryResult> | undefined;
    const evictIfCurrent = () => {
      if (request && geometryCache.current.get(key) === request) {
        geometryCache.current.delete(key);
      }
    };
    request = (async (): Promise<ResolveGeometryResult> => {
      const inline = canonicalAdministrativeAoiGeometry(candidate.geometry ?? candidate.geojson);
      if (inline) return { ok: true, geometry: inline };
      const resolved = await services.resolve(candidate);
      if (resolved && typeof resolved === "object" && "ok" in resolved && !resolved.ok) {
        evictIfCurrent();
        if (resolved.code === "BOUNDARY_GEOMETRY_UNAVAILABLE") {
          return { ok: false, kind: "no_polygon" };
        }
        return {
          ok: false,
          kind: "error",
          message: formatBridgeErrorValue(resolved) || resolved.error || t("mapWorkbench.admin.resolveFailed"),
        };
      }
      const boundary = resolved as AdminBoundary | null | undefined;
      const geom = canonicalAdministrativeAoiGeometry(boundary?.geometry ?? boundary?.geojson);
      if (!geom) {
        evictIfCurrent();
        return { ok: false, kind: "no_polygon" };
      }
      return { ok: true, geometry: geom };
    })().catch((reason): ResolveGeometryResult => {
      evictIfCurrent();
      return {
        ok: false,
        kind: "error",
        message:
          formatBridgeErrorValue(reason)
          || (reason instanceof Error ? reason.message : "")
          || t("mapWorkbench.admin.resolveFailed"),
      };
    });
    geometryCache.current.set(key, request);
    return request;
  }, [services, t]);

  const preview = useCallback(async (candidate: AdminBoundary) => {
    const previewSession = dropdownSessionRef.current;
    const previewEpoch = errorEpochRef.current;
    setError(null);
    await previewGate.run(() => resolveGeometry(candidate), (result) => {
      if (!mounted.current || previewSession !== dropdownSessionRef.current) return;
      onPreviewGeometry(result.ok ? result.geometry : null);
      if (!result.ok && previewEpoch === errorEpochRef.current) {
        setError(
          result.kind === "error"
            ? result.message
            : t("mapWorkbench.admin.previewFailed"),
        );
      }
    });
  }, [onPreviewGeometry, previewGate, resolveGeometry, t]);

  const apply = useCallback(async (candidate: AdminBoundary) => {
    cancelPendingSearch();
    errorEpochRef.current += 1;
    const startEpoch = errorEpochRef.current;
    const applySession = dropdownSessionRef.current;
    setError(null);
    const candidateKey = `${candidate.provider || ""}:${candidate.provider_object_id || candidate.boundary_id || candidate.label}`;
    setApplyingKeySynced(candidateKey);
    const applyVersion = ++applyVersionRef.current;
    const applyOwner = ++applyingOwnerRef.current;
    try {
      const result = await resolveGeometry(candidate);
      if (
        !mounted.current
        || applyVersion !== applyVersionRef.current
        || applySession !== dropdownSessionRef.current
      ) {
        return;
      }
      if (!result.ok) {
        if (startEpoch === errorEpochRef.current) {
          setError(
            result.kind === "error"
              ? result.message
              : t("mapWorkbench.admin.invalidPolygonHint"),
          );
        }
        return;
      }
      const geometry = result.geometry;
      const previous = currentSnapshot.current;
      const displayName = candidate.display_name || candidate.label;
      await onReplaceAoi(geometry, displayName, [
        candidate.bbox.west,
        candidate.bbox.south,
        candidate.bbox.east,
        candidate.bbox.north,
      ]);
      if (
        !mounted.current
        || applyVersion !== applyVersionRef.current
        || applySession !== dropdownSessionRef.current
      ) {
        return;
      }
      const auth = resolveAdminBoundaryAuthority(candidate);
      setHistoryList(
        saveAoiSearchHistory({
          label: displayName,
          query: draft ?? undefined,
          bbox: candidate.bbox,
          geometry,
          adminLevel: candidate.admin_level ?? undefined,
          authoritySource: auth.sourceKey,
        })
      );
      setUndo(previous);
      setNotice("replaced");
      setDraft(null);
      setCandidates([]);
      setHistoryOpen(false);
      onPreviewGeometry(null);
    } catch (reason) {
      if (
        mounted.current
        && applyVersion === applyVersionRef.current
        && applySession === dropdownSessionRef.current
        && startEpoch === errorEpochRef.current
      ) {
        setError(reason instanceof Error ? reason.message : t("mapWorkbench.admin.replaceFailed"));
      }
    } finally {
      if (mounted.current && applyingOwnerRef.current === applyOwner) {
        setApplyingKeySynced(null);
      }
    }
  }, [cancelPendingSearch, draft, onPreviewGeometry, onReplaceAoi, resolveGeometry, setApplyingKeySynced, t]);

  const addRegionToMergeBasket = useCallback((item: MergeableRegionItem) => {
    const geometry = canonicalAdministrativeAoiGeometry(item.geometry) ?? item.geometry;
    setMergeBasket((prev) =>
      prev.some(
        (x) =>
          x.id === item.id ||
          areAoiGeometriesEquivalent(x.geometry, geometry),
      )
        ? prev
        : [...prev, { ...item, geometry }]
    );
  }, []);

  const addCandidateToMergeBasket = useCallback(async (candidate: AdminBoundary) => {
    cancelPendingSearch();
    const basketSession = dropdownSessionRef.current;
    const basketEpoch = errorEpochRef.current;
    setError(null);
    const result = await resolveGeometry(candidate);
    if (!mounted.current || basketSession !== dropdownSessionRef.current) return;
    if (!result.ok) {
      if (basketEpoch === errorEpochRef.current) {
        setError(
          result.kind === "error"
            ? result.message
            : t("mapWorkbench.admin.invalidBoundary"),
        );
      }
      return;
    }
    const geometry = result.geometry;
    const id = `${candidate.provider || ""}:${candidate.provider_object_id || candidate.boundary_id || candidate.label}`;
    const label = candidate.display_name || candidate.label;
    const auth = resolveAdminBoundaryAuthority(candidate);
    addRegionToMergeBasket({
      id,
      label,
      bbox: candidate.bbox,
      geometry,
      authoritySource: auth.sourceKey,
    });
  }, [addRegionToMergeBasket, cancelPendingSearch, resolveGeometry, t]);

  const handleApplyMergedRegions = useCallback(async () => {
    if (mergeBasket.length === 0 || applyingKey !== null) return;
    cancelPendingSearch();
    const merged = mergeAoiRegions(mergeBasket);
    const featureCollection = buildMergeFeatureCollection(mergeBasket);
    if (!merged || !featureCollection) {
      setError(t("mapWorkbench.admin.invalidBoundary"));
      return;
    }
    const previous = currentSnapshot.current;
    errorEpochRef.current += 1;
    const startEpoch = errorEpochRef.current;
    setError(null);
    setApplyingKeySynced("merge");
    const applyVersion = ++applyVersionRef.current;
    const applyOwner = ++applyingOwnerRef.current;
    try {
      const normalizeFn = services.normalize ?? normalizeMergedAoiGeometry;
      const normalized = await normalizeFn(
        featureCollection as unknown as Json,
        merged.geometry,
      );
      if (!mounted.current || applyVersion !== applyVersionRef.current) return;
      if (!normalized.ok) {
        if (startEpoch === errorEpochRef.current) {
          setError(normalized.error || t("mapWorkbench.admin.replaceFailed"));
        }
        return;
      }
      const finalTupleBbox = normalized.bbox ?? merged.tupleBbox;
      const finalBbox: Bbox = {
        west: finalTupleBbox[0],
        south: finalTupleBbox[1],
        east: finalTupleBbox[2],
        north: finalTupleBbox[3],
        crs: "EPSG:4326",
      };
      await onReplaceAoi(normalized.geometry, merged.label, finalTupleBbox);
      if (!mounted.current || applyVersion !== applyVersionRef.current) return;
      setHistoryList(
        saveAoiSearchHistory({
          label: merged.label,
          bbox: finalBbox,
          geometry: normalized.geometry,
          authoritySource: "merged_regions",
        })
      );
      setUndo(previous);
      setNotice("replaced");
      setMergeBasket([]);
      setDraft(null);
      setCandidates([]);
      setHistoryOpen(false);
      onPreviewGeometry(null);
    } catch (reason) {
      if (mounted.current && applyVersion === applyVersionRef.current && startEpoch === errorEpochRef.current) {
        setError(reason instanceof Error ? reason.message : t("mapWorkbench.admin.replaceFailed"));
      }
    } finally {
      if (mounted.current && applyingOwnerRef.current === applyOwner) {
        setApplyingKeySynced(null);
      }
    }
  }, [applyingKey, cancelPendingSearch, mergeBasket, onPreviewGeometry, onReplaceAoi, services, setApplyingKeySynced, t]);

  const handleBookmarkCurrent = useCallback(() => {
    if (!workingAoi || !workingGeometry) return;
    const updated = saveAoiBookmark({
      label: aoiLabel || t("mapWorkbench.admin.currentWorkspaceExtent"),
      bbox: workingAoi,
      geometry: workingGeometry,
    });
    setBookmarks(updated);
    setNotice("bookmarked");
  }, [aoiLabel, t, workingAoi, workingGeometry]);

  const handleApplyBookmark = useCallback(async (bm: AoiBookmarkItem) => {
    cancelPendingSearch();
    errorEpochRef.current += 1;
    const startEpoch = errorEpochRef.current;
    setError(null);
    const applyVersion = ++applyVersionRef.current;
    const previous = currentSnapshot.current;
    try {
      await onReplaceAoi(bm.geometry, bm.label, [
        bm.bbox.west,
        bm.bbox.south,
        bm.bbox.east,
        bm.bbox.north,
      ]);
      if (!mounted.current || applyVersion !== applyVersionRef.current) return;
      setUndo(previous);
      setNotice("replaced");
      setBookmarksOpen(false);
      setDraft(null);
      setCandidates([]);
      setHistoryOpen(false);
      onPreviewGeometry(null);
    } catch (reason) {
      if (mounted.current && applyVersion === applyVersionRef.current && startEpoch === errorEpochRef.current) {
        setError(reason instanceof Error ? reason.message : t("mapWorkbench.admin.replaceFailed"));
      }
    }
  }, [cancelPendingSearch, onPreviewGeometry, onReplaceAoi, t]);

  const handleApplyHistory = useCallback(async (item: AoiHistoryItem) => {
    cancelPendingSearch();
    errorEpochRef.current += 1;
    const startEpoch = errorEpochRef.current;
    setError(null);
    const applyVersion = ++applyVersionRef.current;
    const previous = currentSnapshot.current;
    try {
      await onReplaceAoi(item.geometry, item.label, [
        item.bbox.west,
        item.bbox.south,
        item.bbox.east,
        item.bbox.north,
      ]);
      if (!mounted.current || applyVersion !== applyVersionRef.current) return;
      setHistoryList(
        saveAoiSearchHistory({
          label: item.label,
          query: item.query,
          bbox: item.bbox,
          geometry: item.geometry,
          adminLevel: item.adminLevel,
          authoritySource: item.authoritySource,
        })
      );
      setUndo(previous);
      setNotice("replaced");
      setHistoryOpen(false);
      setDraft(null);
      setCandidates([]);
      onPreviewGeometry(null);
    } catch (reason) {
      if (mounted.current && applyVersion === applyVersionRef.current && startEpoch === errorEpochRef.current) {
        setError(reason instanceof Error ? reason.message : t("mapWorkbench.admin.replaceFailed"));
      }
    }
  }, [cancelPendingSearch, onPreviewGeometry, onReplaceAoi, t]);

  const restore = useCallback(async () => {
    if (!undo) return;
    cancelPendingSearch();
    errorEpochRef.current += 1;
    const startEpoch = errorEpochRef.current;
    setError(null);
    const applyVersion = ++applyVersionRef.current;
    try {
      await onReplaceAoi(undo.geometry, undo.label, undo.bbox ? [undo.bbox.west, undo.bbox.south, undo.bbox.east, undo.bbox.north] : null);
      if (!mounted.current || applyVersion !== applyVersionRef.current) return;
      setUndo(null);
      setNotice("restored");
      setDraft(null);
      setCandidates([]);
    } catch (reason) {
      if (mounted.current && applyVersion === applyVersionRef.current && startEpoch === errorEpochRef.current) {
        setError(reason instanceof Error ? reason.message : t("mapWorkbench.admin.restoreFailed"));
      }
    }
  }, [cancelPendingSearch, onReplaceAoi, t, undo]);

  const topCandidateAuthority = useMemo(() => {
    if (candidates.length === 0) return null;
    return resolveAdminBoundaryAuthority(candidates[0]);
  }, [candidates]);

  const hasInlineUndo = Boolean(undo && !loading && applyingKey === null && draft === null);
  const hasInlineClear = Boolean(!loading && applyingKey === null && (workingAoi !== null || (draft !== null && draft.length > 0)));

  return (
    <div ref={rootRef} className="relative min-w-0 flex-1">
      {notice && (
        <span role="status" className="sr-only">
          {notice === "replaced"
            ? t("mapWorkbench.admin.replaced")
            : notice === "restored"
              ? t("mapWorkbench.admin.restored")
              : t("mapWorkbench.admin.bookmarkedCurrent")}
        </span>
      )}

      {/* 多区域合并篮横条 */}
      {mergeBasket.length > 0 && (
        <div
          data-testid="aoi-merge-basket"
          className="mb-2 rounded-[10px] border border-sp-line bg-sp-card p-2 text-xs space-y-1.5"
        >
          <div className="flex items-center justify-between gap-2">
            <span className="flex items-center gap-1 font-semibold text-sp-text">
              <Layers className="h-3.5 w-3.5 text-sp-accent" />
              <span>{t("mapWorkbench.admin.mergeBasketTitle", { count: mergeBasket.length })}</span>
            </span>
            <div className="flex items-center gap-1">
              <button
                type="button"
                data-testid="aoi-merge-apply-btn"
                disabled={applyingKey !== null}
                onClick={() => void handleApplyMergedRegions()}
                className="rounded-[6px] bg-sp-accent-fill px-2 py-0.5 text-xs font-semibold text-sp-accent-ink hover:opacity-90 cursor-pointer disabled:opacity-50"
              >
                {applyingKey === "merge" ? t("mapWorkbench.admin.mergingBtn") : t("mapWorkbench.admin.mergeApplyBtn")}
              </button>
              <button
                type="button"
                aria-label={t("mapWorkbench.admin.clearMergeListAria")}
                onClick={() => setMergeBasket([])}
                className="p-0.5 text-sp-text-muted hover:text-sp-text cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>
          <div className="flex flex-wrap gap-1">
            {mergeBasket.map((item) => (
              <span
                key={item.id}
                className="inline-flex items-center gap-1 rounded-full bg-sp-surface border border-sp-line px-2 py-0.5 text-xs text-sp-text"
              >
                <span className="truncate max-w-[120px]">{item.label}</span>
                <button
                  type="button"
                  aria-label={t("mapWorkbench.admin.removeMergeItemAria", { label: item.label })}
                  onClick={() =>
                    setMergeBasket((prev) => prev.filter((x) => x.id !== item.id))
                  }
                  className="text-sp-text-muted hover:text-sp-danger-text cursor-pointer"
                >
                  <X className="h-3 w-3" />
                </button>
              </span>
            ))}
          </div>
          {error && (
            <div
              role="alert"
              data-testid="aoi-admin-error-banner"
              className="flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-danger-bg px-2 py-2 text-xs text-sp-danger-text"
            >
              <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" aria-hidden="true" />
              <span className="min-w-0 flex-1 break-words leading-snug">{error}</span>
              <button
                type="button"
                data-testid="aoi-admin-error-dismiss"
                aria-label={t("mapWorkbench.conditions.dismissAoiError")}
                title={t("mapWorkbench.conditions.dismissAoiError")}
                onClick={dismissError}
                className="h-4 w-4 shrink-0 inline-flex items-center justify-center rounded-sp-sm text-sp-danger-text hover:bg-sp-hover cursor-pointer"
              >
                <X className="h-3 w-3" />
              </button>
            </div>
          )}
        </div>
      )}

      <div className="relative flex gap-1">
        <div className="relative min-w-0 flex-1">
          <button
            type="button"
            data-testid="aoi-search-icon"
            title={t("mapWorkbench.admin.openBoundaryModalAria")}
            aria-label={t("mapWorkbench.admin.openBoundaryModalAria")}
            onClick={() => {
              if (onOpenAdminModal) {
                onOpenAdminModal();
              } else {
                setAdminModalOpen(true);
              }
            }}
            className="absolute left-1 top-1/2 -translate-y-1/2 rounded-[6px] p-1 text-sp-text-secondary hover:bg-sp-hover hover:text-sp-accent cursor-pointer z-10 transition-colors"
          >
            <Search className="h-3.5 w-3.5" />
          </button>
          <input
            aria-label={t("mapWorkbench.conditions.spatialExtent")}
            placeholder={
              workingAoi
                ? t("mapWorkbench.conditions.spatialExtent")
                : t("mapWorkbench.conditions.adminSearchPlaceholder")
            }
            value={draft ?? displayValue}
            title={draft === null && workingAoi && displayValue ? displayValue : undefined}
            onFocus={() => {
              setDraft((value) => value ?? (workingAoi ? aoiLabel : ""));
              setNotice(null);
              setHistoryList(getAoiSearchHistory());
            }}
            onChange={(event) => {
              setDraft(event.target.value);
              if (historyOpen) setHistoryOpen(false);
              invalidateDropdownResolves();
              if (composing.current || (event.nativeEvent as InputEvent).isComposing) return;
              scheduleSearch(event.target.value);
            }}
            onCompositionStart={() => {
              composing.current = true;
              if (timer.current) {
                clearTimeout(timer.current);
                timer.current = null;
              }
            }}
            onCompositionEnd={(event) => {
              composing.current = false;
              setDraft(event.currentTarget.value);
              invalidateDropdownResolves();
              scheduleSearch(event.currentTarget.value);
            }}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                cancelPendingSearch();
                invalidateDropdownResolves();
                setDraft(null);
                setCandidates([]);
                setHistoryOpen(false);
                return;
              }
              if (event.key !== "Enter" || composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return;
              event.preventDefault();
              scheduleSearch(event.currentTarget.value, true);
            }}
            className={cn(
              "h-9 w-full truncate rounded-[8px] border border-sp-line bg-sp-card pl-7 text-xs leading-normal placeholder:text-sp-text-muted outline-none focus:border-sp-accent focus:ring-1 focus:ring-sp-accent",
              draft === null && workingAoi && aoiLabel
                ? "text-transparent caret-transparent"
                : "text-sp-text",
              showSearchingSpinner || hasInlineClear ? "pr-7" : "pr-2.5",
            )}
          />
          {draft === null && workingAoi && aoiLabel && (
            <span
              aria-hidden="true"
              data-testid="aoi-display-label"
              className={cn(
                "pointer-events-none absolute top-1/2 -translate-y-1/2 left-7 truncate text-xs leading-normal text-sp-text",
                showSearchingSpinner || hasInlineClear ? "right-7" : "right-2.5",
              )}
            >
              {aoiLabel}
            </span>
          )}
          {showSearchingSpinner ? (
            <Loader2 aria-label={t("mapWorkbench.admin.searching")} className="absolute right-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 animate-spin text-sp-accent" />
          ) : hasInlineClear ? (
            <button
              type="button"
              data-testid="aoi-search-clear"
              title={t("mapWorkbench.admin.clearSpatialExtentAria")}
              aria-label={t("mapWorkbench.admin.clearSpatialExtentAria")}
              onClick={() => {
                cancelPendingSearch();
                invalidateDropdownResolves();
                const clearVersion = ++applyVersionRef.current;
                dismissError();
                const clearEpoch = errorEpochRef.current;
                setDraft(null);
                setCandidates([]);
                setNotice(null);
                setUndo(null);
                setHistoryOpen(false);
                setBookmarksOpen(false);
                onPreviewGeometry(null);
                if (workingAoi !== null) {
                  void onReplaceAoi(null, "", null).catch((reason) => {
                    if (
                      mounted.current &&
                      applyVersionRef.current === clearVersion &&
                      errorEpochRef.current === clearEpoch
                    ) {
                      setError(reason instanceof Error ? reason.message : t("mapWorkbench.admin.replaceFailed"));
                    }
                  });
                }
              }}
              className="absolute right-1 top-1/2 -translate-y-1/2 rounded p-1 text-sp-text-muted hover:bg-sp-hover hover:text-sp-text cursor-pointer transition-colors"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          ) : null}
        </div>

        {/* 行政区检索历史按钮 */}
        <button
          type="button"
          data-testid="aoi-history-trigger"
          aria-label={t("mapWorkbench.admin.historyTriggerAria")}
          title={t("mapWorkbench.admin.historyTriggerAria")}
          onMouseDown={(event) => {
            event.preventDefault();
          }}
          onClick={() => {
            setHistoryList(getAoiSearchHistory());
            setBookmarksOpen(false);
            if (candidates.length > 0) {
              cancelPendingSearch();
              invalidateDropdownResolves();
              setCandidates([]);
              setHistoryOpen(true);
            } else {
              setHistoryOpen((prev) => !prev);
            }
          }}
          className={cn(
            "h-9 w-[30px] shrink-0 rounded-[8px] border border-sp-line inline-flex items-center justify-center transition-colors cursor-pointer",
            historyOpen
              ? "bg-sp-selected text-sp-accent"
              : "bg-sp-card text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover"
          )}
        >
          <History className="h-3.5 w-3.5" />
        </button>

        {/* 范围收藏夹按钮 */}
        <button
          type="button"
          data-testid="aoi-bookmarks-trigger"
          aria-label={t("mapWorkbench.admin.bookmarksTriggerAria")}
          title={t("mapWorkbench.admin.bookmarksTriggerTitle")}
          onMouseDown={(event) => {
            event.preventDefault();
          }}
          onClick={() => {
            setBookmarks(getAoiBookmarks());
            setHistoryOpen(false);
            if (candidates.length > 0) {
              cancelPendingSearch();
              invalidateDropdownResolves();
              setCandidates([]);
              setBookmarksOpen(true);
            } else {
              setBookmarksOpen((prev) => !prev);
            }
          }}
          className={cn(
            "h-9 w-[30px] shrink-0 rounded-[8px] border border-sp-line inline-flex items-center justify-center transition-colors cursor-pointer",
            bookmarksOpen
              ? "bg-sp-selected text-sp-accent"
              : "bg-sp-card text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover"
          )}
        >
          <Bookmark className="h-3.5 w-3.5" />
        </button>
      </div>
      {(hasInlineUndo || (workingAoi && areaText)) && (
        <div
          data-testid="aoi-meta-row"
          className="mt-1.5 flex flex-wrap items-center justify-between gap-1.5 px-0.5 text-xs leading-tight text-sp-text-muted"
        >
          {workingAoi && areaText ? (
            <span
              data-testid="aoi-area-badge"
              className="inline-flex items-center rounded-sp-sm bg-sp-surface-muted px-1.5 py-0.5 text-xs font-medium text-sp-text-secondary ring-1 ring-sp-line/70 whitespace-nowrap shrink-0 tabular-nums"
            >
              {areaText}
            </span>
          ) : <span />}
          {hasInlineUndo && (
            <button
              type="button"
              data-testid="aoi-undo-replace-btn"
              title={`${t("mapWorkbench.admin.replaced")} · ${t("mapWorkbench.admin.undo")}`}
              aria-label={t("mapWorkbench.admin.undo")}
              onClick={() => void restore()}
              className="inline-flex shrink-0 items-center gap-1 rounded px-1 py-0.5 text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-accent cursor-pointer transition-colors outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
            >
              <RotateCcw className="h-3 w-3" />
              <span>{t("mapWorkbench.admin.undo")}</span>
            </button>
          )}
        </div>
      )}

      {error && mergeBasket.length === 0 && (
        <div
          role="alert"
          data-testid="aoi-admin-error-banner"
          className="mt-2 flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-danger-bg px-2 py-2 text-xs text-sp-danger-text"
        >
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5" aria-hidden="true" />
          <span className="min-w-0 flex-1 break-words leading-snug">{error}</span>
          <button
            type="button"
            data-testid="aoi-admin-error-dismiss"
            aria-label={t("mapWorkbench.conditions.dismissAoiError")}
            title={t("mapWorkbench.conditions.dismissAoiError")}
            onClick={dismissError}
            className="h-4 w-4 shrink-0 inline-flex items-center justify-center rounded-sp-sm text-sp-danger-text hover:bg-sp-hover cursor-pointer"
          >
            <X className="h-3 w-3" />
          </button>
        </div>
      )}
      {candidates.length > 0 && (
        <div role="listbox" aria-label={t("mapWorkbench.admin.candidates")} className="absolute left-0 right-[-34px] top-full z-[1100] mt-1 max-h-80 overflow-y-auto rounded-[10px] bg-sp-surface p-1.5 shadow-overlay border border-sp-line">
          {topCandidateAuthority && (
            <div
              data-testid="aoi-candidates-header"
              className="flex flex-nowrap items-center justify-between gap-1.5 px-2 py-1 text-xs leading-tight text-sp-text-muted border-b border-sp-divider mb-0.5"
            >
              <span className="inline-flex shrink-0 items-center gap-1 whitespace-nowrap">
                <ShieldCheck className="h-3 w-3 shrink-0 text-sp-accent" />
                <span>
                  {t("mapWorkbench.admin.sourcePrefix", {
                    source: formatAuthorityBadgeDisplay(
                      topCandidateAuthority.badgeZh,
                      topCandidateAuthority.sourceKey,
                      t,
                    ),
                  })}
                </span>
              </span>
              <span className="truncate whitespace-nowrap text-right">{t("mapWorkbench.admin.clickReplacePlusMerge")}</span>
            </div>
          )}
          {candidates.map((candidate) => {
            const label = adminBoundaryFullPath(candidate);
            const key = `${candidate.provider || ""}:${candidate.provider_object_id || candidate.boundary_id || candidate.label}`;
            const isApplying = applyingKey === key;
            return (
              <div key={key} className="flex items-center gap-1">
                <button
                  type="button"
                  role="option"
                  aria-selected="false"
                  disabled={applyingKey !== null}
                  title={label}
                  onMouseEnter={() => void preview(candidate)}
                  onFocus={() => void preview(candidate)}
                  onMouseLeave={clearPreview}
                  onBlur={clearPreview}
                  onClick={() => void apply(candidate)}
                  className="min-w-0 flex-1 h-8 rounded-[8px] px-2.5 text-left text-xs text-sp-text hover:bg-sp-hover focus:bg-sp-hover focus:outline-none truncate cursor-pointer disabled:opacity-60 inline-flex items-center gap-1.5"
                >
                  {isApplying && <Loader2 className="h-3 w-3 animate-spin text-sp-accent shrink-0" />}
                  <span className="truncate">
                    {isApplying ? t("mapWorkbench.admin.loadingBoundarySuffix", { label }) : label}
                  </span>
                </button>
                <button
                  type="button"
                  aria-label={t("mapWorkbench.admin.addMergeAria", { label })}
                  title={t("mapWorkbench.admin.addMergeBasketTitle")}
                  disabled={applyingKey !== null}
                  onClick={() => void addCandidateToMergeBasket(candidate)}
                  className="shrink-0 h-8 w-8 rounded-[8px] inline-flex items-center justify-center text-xs text-sp-accent hover:bg-sp-hover cursor-pointer disabled:opacity-50"
                >
                  +
                </button>
              </div>
            );
          })}

          {/* 最近检索历史位于候选列表下方 */}
          {historyList.length > 0 && (
            <div
              data-testid="aoi-candidates-history-section"
              className="mt-1.5 border-t border-sp-divider pt-1.5 space-y-1"
            >
              <div className="flex items-center justify-between px-2 py-0.5 text-xs text-sp-text-muted">
                <span className="inline-flex items-center gap-1 font-medium">
                  <History className="h-3 w-3 text-sp-accent" />
                  <span>{t("mapWorkbench.admin.recentHistoryTitle")}</span>
                </span>
                <button
                  type="button"
                  onClick={() => setHistoryList(clearAoiSearchHistory())}
                  className="rounded-[6px] px-1.5 py-0.5 text-xs text-sp-text-muted hover:text-sp-danger-text hover:bg-sp-hover cursor-pointer"
                >
                  {t("mapWorkbench.admin.clearHistoryBtn")}
                </button>
              </div>
              {historyList.slice(0, 4).map((item) => (
                <div
                  key={item.id}
                  data-testid="aoi-candidates-history-item"
                  className="flex items-center justify-between gap-1.5 rounded-[8px] px-2.5 py-1.5 hover:bg-sp-hover"
                >
                  <button
                    type="button"
                    onMouseEnter={() => onPreviewGeometry(item.geometry)}
                    onMouseLeave={clearPreview}
                    onClick={() => void handleApplyHistory(item)}
                    className="min-w-0 flex-1 text-left text-xs text-sp-text truncate cursor-pointer"
                    title={item.label}
                  >
                    <span className="font-medium">{item.label}</span>
                    {item.adminLevel && (
                      <span className="ml-1.5 text-sp-text-muted">· {item.adminLevel}</span>
                    )}
                  </button>
                  <div className="flex items-center gap-1 shrink-0">
                    <button
                      type="button"
                      title={t("mapWorkbench.admin.addMultiMergeTitle")}
                      aria-label={t("mapWorkbench.admin.mergeHistoryAria", { label: item.label })}
                      onClick={(event) => {
                        event.stopPropagation();
                        addRegionToMergeBasket({
                          id: item.id,
                          label: item.label,
                          bbox: item.bbox,
                          geometry: item.geometry,
                          authoritySource: item.authoritySource,
                        });
                      }}
                      className="h-6 w-6 rounded-[6px] inline-flex items-center justify-center text-xs text-sp-accent hover:bg-sp-card cursor-pointer"
                    >
                      +
                    </button>
                    <button
                      type="button"
                      aria-label={t("mapWorkbench.admin.deleteHistoryAria", { label: item.label })}
                      onClick={(event) => {
                        event.stopPropagation();
                        setHistoryList(removeAoiSearchHistoryItem(item.id));
                      }}
                      className="rounded-[6px] p-1 text-sp-text-muted hover:text-sp-danger-text hover:bg-sp-hover cursor-pointer"
                    >
                      <Trash2 className="h-3 w-3" />
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {/* 行政区检索历史弹出面板 */}
      {historyOpen && (
        <div
          data-testid="aoi-history-popover"
          className="sp-popover-blur-in origin-top-right absolute inset-x-0 top-full z-[1100] mt-1 rounded-[10px] border border-sp-line bg-sp-surface p-2.5 shadow-overlay text-xs space-y-2"
        >
          <div className="flex items-center justify-between gap-2 pb-1.5 border-b border-sp-divider">
            <span className="flex items-center gap-1.5 font-semibold text-sp-text">
              <History className="h-3.5 w-3.5 text-sp-accent" />
              <span>{t("mapWorkbench.admin.recentHistoryTitle")}</span>
            </span>
            <div className="flex items-center gap-1.5">
              {historyList.length > 0 && (
                <button
                  type="button"
                  data-testid="aoi-history-clear-btn"
                  onClick={() => setHistoryList(clearAoiSearchHistory())}
                  className="rounded-[6px] px-1.5 py-0.5 text-xs text-sp-text-muted hover:text-sp-danger-text hover:bg-sp-hover cursor-pointer"
                >
                  {t("mapWorkbench.admin.clearHistoryBtn")}
                </button>
              )}
              <button
                type="button"
                aria-label={t("mapWorkbench.admin.closeHistoryAria")}
                onClick={() => setHistoryOpen(false)}
                className="rounded-[6px] p-0.5 text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>

          {historyList.length === 0 ? (
            <EmptyState
              kind="first-use"
              size="row"
              title={t("mapWorkbench.admin.emptyHistoryTitle")}
            />
          ) : (
            <div className="max-h-52 overflow-y-auto space-y-1">
              {historyList.map((item) => (
                <div
                  key={item.id}
                  data-testid="aoi-history-item"
                  className="flex items-center justify-between gap-2 rounded-[8px] px-2 py-1.5 hover:bg-sp-hover"
                >
                  <button
                    type="button"
                    onMouseEnter={() => onPreviewGeometry(item.geometry)}
                    onMouseLeave={clearPreview}
                    onClick={() => void handleApplyHistory(item)}
                    className="min-w-0 flex-1 text-left text-xs text-sp-text truncate cursor-pointer"
                    title={item.label}
                  >
                    <span className="font-medium">{item.label}</span>
                    {item.adminLevel && (
                      <span className="ml-1.5 text-sp-text-muted">· {item.adminLevel}</span>
                    )}
                  </button>
                  <div className="flex items-center gap-1 shrink-0">
                    <button
                      type="button"
                      title={t("mapWorkbench.admin.addMultiMergeTitle")}
                      aria-label={t("mapWorkbench.admin.mergeHistoryAria", { label: item.label })}
                      onClick={(event) => {
                        event.stopPropagation();
                        addRegionToMergeBasket({
                          id: item.id,
                          label: item.label,
                          bbox: item.bbox,
                          geometry: item.geometry,
                          authoritySource: item.authoritySource,
                        });
                      }}
                      className="rounded-[6px] px-1.5 py-0.5 text-xs text-sp-accent hover:bg-sp-card cursor-pointer"
                    >
                      {t("mapWorkbench.admin.plusMergeBtn")}
                    </button>
                    <button
                      type="button"
                      aria-label={t("mapWorkbench.admin.deleteHistoryAria", { label: item.label })}
                      onClick={() => setHistoryList(removeAoiSearchHistoryItem(item.id))}
                      className="rounded-[6px] p-1 text-sp-text-muted hover:text-sp-danger-text hover:bg-sp-hover cursor-pointer"
                    >
                      <Trash2 className="h-3 w-3" />
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {/* 范围收藏夹弹出面板 */}
      {bookmarksOpen && (
        <div
          data-testid="aoi-bookmarks-popover"
          className="sp-popover-blur-in origin-top-right absolute inset-x-0 top-full z-[1100] mt-1 rounded-[10px] border border-sp-line bg-sp-surface p-2.5 shadow-overlay text-xs space-y-2"
        >
          <div className="flex items-center justify-between gap-2 pb-1.5 border-b border-sp-divider">
            <span className="font-semibold text-sp-text">{t("mapWorkbench.admin.bookmarksTriggerAria")}</span>
            <div className="flex items-center gap-1.5">
              {workingAoi && workingGeometry && (
                <button
                  type="button"
                  data-testid="aoi-bookmark-save-current"
                  onClick={handleBookmarkCurrent}
                  className="inline-flex items-center gap-1 rounded-[6px] bg-sp-card border border-sp-line px-2 py-0.5 text-xs text-sp-accent hover:bg-sp-hover cursor-pointer"
                >
                  <Plus className="h-3 w-3" />
                  <span>{t("mapWorkbench.admin.saveCurrentBookmarkBtn")}</span>
                </button>
              )}
              <button
                type="button"
                aria-label={t("mapWorkbench.admin.closeBookmarksAria")}
                onClick={() => setBookmarksOpen(false)}
                className="rounded-[6px] p-0.5 text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>

          {bookmarks.length === 0 ? (
            <EmptyState
              kind="first-use"
              size="row"
              title={t("mapWorkbench.admin.emptyBookmarksTitle")}
            />
          ) : (
            <div className="max-h-52 overflow-y-auto space-y-1">
              {bookmarks.map((bm) => (
                <div
                  key={bm.id}
                  className="flex items-center justify-between gap-2 rounded-[8px] px-2 py-1.5 hover:bg-sp-hover"
                >
                  <button
                    type="button"
                    onClick={() => void handleApplyBookmark(bm)}
                    className="min-w-0 flex-1 text-left text-xs text-sp-text truncate cursor-pointer"
                    title={bm.label}
                  >
                    {bm.label}
                  </button>
                  <div className="flex items-center gap-1 shrink-0">
                    <button
                      type="button"
                      title={t("mapWorkbench.admin.addMultiMergeTitle")}
                      aria-label={t("mapWorkbench.admin.mergeBookmarkAria", { label: bm.label })}
                      onClick={(event) => {
                        event.stopPropagation();
                        addRegionToMergeBasket({
                          id: bm.id,
                          label: bm.label,
                          bbox: bm.bbox,
                          geometry: bm.geometry,
                          authoritySource: bm.authoritySource,
                        });
                      }}
                      className="rounded-[6px] px-1.5 py-0.5 text-xs text-sp-accent hover:bg-sp-card cursor-pointer"
                    >
                      {t("mapWorkbench.admin.plusMergeBtn")}
                    </button>
                    <button
                      type="button"
                      aria-label={t("mapWorkbench.admin.deleteBookmarkAria", { label: bm.label })}
                      onClick={() => setBookmarks(removeAoiBookmark(bm.id))}
                      className="rounded-[6px] p-1 text-sp-text-muted hover:text-sp-danger-text hover:bg-sp-hover cursor-pointer"
                    >
                      <Trash2 className="h-3 w-3" />
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {adminModalOpen && (
        <AdminBoundaryModal
          open={adminModalOpen}
          onClose={() => setAdminModalOpen(false)}
          services={{
            search: (q) => services.search(q, 10),
            resolve: services.resolve,
          }}
          onSelectBoundary={async (geom, displayName, bboxTuple) => {
            const previous = currentSnapshot.current;
            await onReplaceAoi(geom, displayName, bboxTuple);
            setHistoryList(getAoiSearchHistory());
            setUndo(previous);
            setNotice("replaced");
            setDraft(null);
            setCandidates([]);
            setHistoryOpen(false);
            onPreviewGeometry(null);
            setAdminModalOpen(false);
          }}
        />
      )}
    </div>
  );
}
