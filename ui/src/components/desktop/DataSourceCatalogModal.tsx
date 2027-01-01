/**
 * DataSourceCatalogModal.tsx
 * 数据源目录弹窗组件
 */

import React, { useState, useMemo, useEffect, useRef } from "react";
import {
  Search,
  X,
  Radio,
  Eye,
  Mountain,
  Compass,
  Clock,
  Cloud,
  Layers,
  Activity,
  ChevronRight,
  ChevronDown,
  Globe,
  KeyRound,
  AlertCircle,
  ExternalLink,
  Pin,
  Columns2,
  SlidersHorizontal,
  BookOpen,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { isTopModalOverlay, ModalOverlay } from "@/components/ui/ModalOverlay";
import { markTopModalOpen } from "@/shell/api/settingsModalLayer";
import { EmptyState } from "@/components/ui/EmptyState";
import { useI18n } from "@/i18n";
import { getStorage } from "@/lib/webStorage";
import {
  getCredentialStatus,
  isTauriDesktopHost,
  openExternalUrl,
  queryOpenGeodata,
  type Bbox,
  type CredentialStatus,
} from "@/lib/bridge";
import type { OpenScienceInvoker } from "@/lib/openScienceBridge";
import type { SourceDescriptor } from "@/shell/api/types";
import { getAccountStatuses, isAccountStatusesWired } from "@/shell/api";
import { SubsetCornerBadge, SubsetScissorsIcon } from "./SubsetScissorsIcon";
import {
  getWorkbenchToolOptions,
  updateWorkbenchToolOptions,
} from "./ManualConditionsPanel";
import {
  buildCatalogItems,
  filterCatalogItems,
  computeCategoryCounts,
  getNextSelectableIndex,
  recordRecentSourceId,
  getRecentSourceIds,
  CATALOG_METADATA_REGISTRY,
  type CatalogCategoryKey,
  type CatalogBandTag,
  type CatalogAccountTag,
  type CatalogItem,
} from "@/lib/dataSourceCatalogLogic";
import {
  DEFAULT_SCIENTIFIC_FACET_FILTERS,
  MAX_COMPARE_SOURCES,
  POPULAR_CATALOG_CHIPS,
  countActiveScientificFacets,
  filterByScientificFacets,
  formatVerticalDatumBadge,
  getPinnedSourceIds,
  getSourceScientificProfile,
  sortCatalogItemsWithPinned,
  toggleCompareCandidateId,
  togglePinnedSourceId,
  type CatalogLicenseTier,
  type CatalogSensorFamily,
  type ScientificFacetFilters,
  type SpatialResolutionTier,
  type VerticalDatumKind,
} from "@/lib/dataSourceCatalogFacets";
import {
  GEE_CATALOG_THEMES,
  filterGeePublicCatalog,
  type GeeCatalogTheme,
  type GeePublicDatasetEntry,
} from "@/lib/geePublicCatalogIndex";
import {
  localizeGeeDatasetEntry,
  localizeGeeThemeLabel,
} from "@/lib/dataSourceCatalogTranslations";
import { OpenScienceDiscoveryPanel } from "./OpenScienceDiscoveryPanel";
import { EgmsCatalogPanel } from "@/components/workbench/EgmsCatalogPanel";
import { DatasetComparisonDrawer } from "./DatasetComparisonDrawer";
import type { MapWorkspaceId } from "@/lib/mapLayers/unifiedTypes";
import type { EgmsBbox } from "@/lib/egmsBridge";

function mapCredentialStatusToAccountStates(status: CredentialStatus): Record<string, string> {
  const mapLoginPair = (raw: string | undefined): string => {
    const val = typeof raw === "string" ? raw.trim() : "";
    if (!val || val === "none" || val === "incomplete") return "credentials_missing";
    if (val === "unavailable") return "service_unavailable";
    return "login_required";
  };
  const mapOpentopography = (raw: string | undefined): string => {
    const val = typeof raw === "string" ? raw.trim() : "";
    if (val === "set") return "logged_in";
    if (val === "unavailable") return "service_unavailable";
    return "credentials_missing";
  };
  const mapGacos = (raw: string | undefined): string => {
    const val = typeof raw === "string" ? raw.trim() : "";
    if (!val || val === "none") return "credentials_missing";
    if (val === "unavailable") return "service_unavailable";
    return "logged_in";
  };
  return {
    cdse: mapLoginPair(status.cdse),
    usgs_m2m: mapLoginPair(status.usgs),
    earthdata: mapLoginPair(status.earthdata),
    bhoonidhi: mapLoginPair(status.bhoonidhi),
    mpc: "not_required",
    opentopography: mapOpentopography(status.opentopography),
    gacos: mapGacos(status.gacos),
  };
}

const DATA_CATALOG_LAST_STATE_KEY = "eostage.dataCatalog.lastState.v1";

const VALID_CATALOG_CATEGORIES: ReadonlySet<CatalogCategoryKey> = new Set([
  "recent",
  "primary-all",
  "primary-sar",
  "primary-optical",
  "primary-dem",
  "primary-thematic",
  "auxiliary-all",
  "auxiliary-orbit",
  "auxiliary-atmospheric",
  "auxiliary-geodesy",
  "gee-catalog",
  "open-science",
  "egms",
]);
const VALID_BAND_TAGS: ReadonlySet<CatalogBandTag> = new Set(["all", "C", "L", "S"]);
const RADAR_BAND_FILTER_CATEGORIES: ReadonlySet<CatalogCategoryKey> = new Set([
  "recent",
  "primary-all",
  "primary-sar",
]);
const VALID_ACCOUNT_TAGS: ReadonlySet<CatalogAccountTag> = new Set([
  "all",
  "free",
  "account_required",
]);
const VALID_GEE_THEMES: ReadonlySet<GeeCatalogTheme> = new Set(GEE_CATALOG_THEMES.map((t) => t.id));

interface PersistedCatalogModalState {
  activeCategory: CatalogCategoryKey;
  highlightedId: string | null;
  bandFilter: CatalogBandTag;
  accountFilter: CatalogAccountTag;
  geeTheme: GeeCatalogTheme;
  scrollTop: number;
}

function loadLastCatalogModalState(): PersistedCatalogModalState | null {
  try {
    const storage = getStorage();
    if (!storage) return null;
    const raw = storage.getItem(DATA_CATALOG_LAST_STATE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<PersistedCatalogModalState> | null;
    if (!parsed || typeof parsed !== "object") return null;
    const activeCategory =
      typeof parsed.activeCategory === "string" &&
      VALID_CATALOG_CATEGORIES.has(parsed.activeCategory as CatalogCategoryKey) &&
      parsed.activeCategory !== "open-science" &&
      parsed.activeCategory !== "egms"
        ? (parsed.activeCategory as CatalogCategoryKey)
        : null;
    if (!activeCategory) return null;
    const highlightedId =
      typeof parsed.highlightedId === "string" && parsed.highlightedId.trim()
        ? parsed.highlightedId.trim()
        : null;
    const bandFilter =
      RADAR_BAND_FILTER_CATEGORIES.has(activeCategory) &&
      typeof parsed.bandFilter === "string" &&
      VALID_BAND_TAGS.has(parsed.bandFilter as CatalogBandTag)
        ? (parsed.bandFilter as CatalogBandTag)
        : "all";
    const accountFilter =
      typeof parsed.accountFilter === "string" &&
      VALID_ACCOUNT_TAGS.has(parsed.accountFilter as CatalogAccountTag)
        ? (parsed.accountFilter as CatalogAccountTag)
        : "all";
    const geeTheme =
      typeof parsed.geeTheme === "string" && VALID_GEE_THEMES.has(parsed.geeTheme as GeeCatalogTheme)
        ? (parsed.geeTheme as GeeCatalogTheme)
        : "all";
    const scrollTop =
      typeof parsed.scrollTop === "number" && Number.isFinite(parsed.scrollTop) && parsed.scrollTop >= 0
        ? parsed.scrollTop
        : 0;
    return { activeCategory, highlightedId, bandFilter, accountFilter, geeTheme, scrollTop };
  } catch {
    return null;
  }
}

function saveLastCatalogModalState(state: PersistedCatalogModalState): void {
  try {
    const storage = getStorage();
    if (!storage) return;
    storage.setItem(DATA_CATALOG_LAST_STATE_KEY, JSON.stringify(state));
  } catch {
    // 忽略存储限制或隐私模式写入异常
  }
}

export interface DataSourceCatalogModalProps {
  isOpen: boolean;
  onClose: () => void;
  availableSources: SourceDescriptor[];
  activeResourceId: string;
  onSelectSource: (resourceId: string) => void;
  workingBbox?: Bbox | null;
  workingGeometry?: Record<string, unknown> | null;
  mapWorkspaceId?: MapWorkspaceId;
  workspaceId?: string | null;
  onOpenAccountSettings?: () => void;
  accountStatuses?: Record<string, string>;
  /** Lock modal strictly to Google Earth Engine catalog items (e.g. when opened from GEE mode). */
  lockedToGee?: boolean;
  /** Auto-close the modal when window location hash changes across routes (default true). */
  closeOnHashChange?: boolean;
  /** Optional initial category override when opened (e.g. "open-science" from Command Palette fallback). */
  initialCategory?: CatalogCategoryKey;
  /** Optional initial query to pre-populate catalog search or Open Science discovery. */
  initialQuery?: string;
  /** Optional custom Open Science IPC invoker (used by tests or non-Tauri harnesses). */
  openScienceInvoker?: OpenScienceInvoker;
}

export function DataSourceCatalogModal({
  isOpen,
  onClose,
  availableSources,
  activeResourceId,
  onSelectSource,
  workingBbox,
  workingGeometry,
  mapWorkspaceId,
  workspaceId,
  onOpenAccountSettings,
  accountStatuses: externalAccountStatuses,
  lockedToGee = false,
  closeOnHashChange = true,
  initialCategory,
  initialQuery,
  openScienceInvoker,
}: DataSourceCatalogModalProps) {
  const { t, locale } = useI18n();

  const [searchQuery, setSearchQuery] = useState("");
  const [activeCategory, setActiveCategory] = useState<CatalogCategoryKey>("primary-sar");
  const [bandFilter, setBandFilter] = useState<CatalogBandTag>("all");
  const [accountFilter, setAccountFilter] = useState<CatalogAccountTag>("all");
  const [scientificFacets, setScientificFacets] = useState<ScientificFacetFilters>(
    DEFAULT_SCIENTIFIC_FACET_FILTERS
  );
  const [facetsExpanded, setFacetsExpanded] = useState(false);
  const [pinnedIds, setPinnedIds] = useState<string[]>([]);
  const [compareIds, setCompareIds] = useState<string[]>([]);
  const [isCompareOpen, setIsCompareOpen] = useState(false);
  const [openScienceSeedQuery, setOpenScienceSeedQuery] = useState("");
  const [highlightedId, setHighlightedId] = useState<string>(activeResourceId);

  const modalRootRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const geeAssetInputRef = useRef<HTMLInputElement | null>(null);
  const listContainerRef = useRef<HTMLDivElement | null>(null);
  const overlayIdRef = useRef<symbol | null>(null);
  if (!overlayIdRef.current) {
    overlayIdRef.current = Symbol("DataSourceCatalogModal");
  }
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  // 1. 最近使用 ID 列表与实时账号会话状态
  const [recentIds, setRecentIds] = useState<string[]>([]);
  const [liveAccountStatuses, setLiveAccountStatuses] = useState<
    Record<string, string> | undefined
  >(undefined);

  const [customGeeAssetId, setCustomGeeAssetId] = useState("");
  const [geeTheme, setGeeTheme] = useState<GeeCatalogTheme>("all");
  const [hydratedForOpen, setHydratedForOpen] = useState(false);
  const lastScrollTopRef = useRef(0);
  const scrollSaveTimerRef = useRef<number | null>(null);

  useEffect(() => {
    if (!isOpen) {
      setHydratedForOpen(false);
      setIsCompareOpen(false);
      if (scrollSaveTimerRef.current !== null) {
        window.clearTimeout(scrollSaveTimerRef.current);
        scrollSaveTimerRef.current = null;
      }
      return;
    }

    const opts = getWorkbenchToolOptions();
    setRecentIds(getRecentSourceIds());
    setPinnedIds(getPinnedSourceIds());
    setScientificFacets(DEFAULT_SCIENTIFIC_FACET_FILTERS);
    setIsCompareOpen(false);
    const normalizedActiveId =
      activeResourceId === "science.sentinel-2.l1c.v1"
        ? "science.sentinel-2.l2a.v1"
        : activeResourceId;
    const effectiveInitialHighlight =
      normalizedActiveId === "science.gee.catalog.v1" &&
      opts.geeSelectedPresetId &&
      opts.geeSelectedPresetId.startsWith("science.gee.")
        ? opts.geeSelectedPresetId
        : normalizedActiveId;

    const saved = lockedToGee ? null : loadLastCatalogModalState();
    const seededQuery = initialQuery?.trim() ?? "";
    let effectiveCategory: CatalogCategoryKey = "primary-sar";

    if (lockedToGee) {
      effectiveCategory = "gee-catalog";
      setActiveCategory("gee-catalog");
      setGeeTheme("all");
      setBandFilter("all");
      setAccountFilter("all");
      setHighlightedId(effectiveInitialHighlight);
      lastScrollTopRef.current = 0;
      setSearchQuery(seededQuery);
      setOpenScienceSeedQuery("");
    } else if (initialCategory && VALID_CATALOG_CATEGORIES.has(initialCategory)) {
      effectiveCategory = initialCategory;
      setActiveCategory(initialCategory);
      setGeeTheme("all");
      setBandFilter("all");
      setAccountFilter("all");
      setHighlightedId(effectiveInitialHighlight);
      lastScrollTopRef.current = 0;
      if (initialCategory === "open-science") {
        setSearchQuery("");
        setOpenScienceSeedQuery(seededQuery);
      } else {
        setSearchQuery(seededQuery);
        setOpenScienceSeedQuery("");
      }
    } else if (saved) {
      effectiveCategory = saved.activeCategory;
      setActiveCategory(saved.activeCategory);
      setGeeTheme(saved.geeTheme);
      setBandFilter(saved.bandFilter);
      setAccountFilter(saved.accountFilter);
      setHighlightedId(saved.highlightedId || effectiveInitialHighlight);
      lastScrollTopRef.current = saved.scrollTop;
      setSearchQuery(seededQuery);
      setOpenScienceSeedQuery("");
    } else {
      const matchedMeta = CATALOG_METADATA_REGISTRY[effectiveInitialHighlight];
      if (matchedMeta?.category) {
        effectiveCategory = matchedMeta.category;
      } else if (effectiveInitialHighlight.startsWith("science.gee.")) {
        effectiveCategory = "gee-catalog";
      } else {
        effectiveCategory = "primary-sar";
      }
      setActiveCategory(effectiveCategory);
      setGeeTheme("all");
      setBandFilter("all");
      setAccountFilter("all");
      setHighlightedId(effectiveInitialHighlight);
      lastScrollTopRef.current = 0;
      setSearchQuery(seededQuery);
      setOpenScienceSeedQuery("");
    }

    setCustomGeeAssetId(
      opts.geeAssetId && opts.geeAssetId !== "ALL" ? opts.geeAssetId : ""
    );
    setHydratedForOpen(true);

    const restoreTop =
      effectiveCategory === "open-science" || effectiveCategory === "egms"
        ? 0
        : (saved?.scrollTop ?? 0);
    if (restoreTop > 0 && typeof window.requestAnimationFrame === "function") {
      window.requestAnimationFrame(() => {
        if (listContainerRef.current) {
          listContainerRef.current.scrollTop = restoreTop;
        }
      });
    }
    const focusTimer = window.setTimeout(() => {
      if (effectiveCategory === "open-science") {
        const openScienceInput = modalRootRef.current?.querySelector<HTMLInputElement>(
          '[data-testid="open-science-query-input"]'
        );
        openScienceInput?.focus();
      } else if (effectiveCategory === "egms") {
        const egmsSearchBtn = modalRootRef.current?.querySelector<HTMLButtonElement>(
          '[data-testid="egms-search-btn"]'
        );
        egmsSearchBtn?.focus();
      } else {
        searchInputRef.current?.focus();
      }
    }, 50);
    return () => window.clearTimeout(focusTimer);
  }, [isOpen, activeResourceId, lockedToGee, initialCategory, initialQuery]);

  useEffect(() => {
    if (
      !isOpen ||
      lockedToGee ||
      !hydratedForOpen ||
      activeCategory === "open-science" ||
      activeCategory === "egms"
    ) return;
    saveLastCatalogModalState({
      activeCategory,
      highlightedId: highlightedId || null,
      bandFilter,
      accountFilter,
      geeTheme,
      scrollTop: lastScrollTopRef.current,
    });
  }, [
    isOpen,
    lockedToGee,
    hydratedForOpen,
    activeCategory,
    highlightedId,
    bandFilter,
    accountFilter,
    geeTheme,
  ]);

  useEffect(() => {
    return () => {
      if (scrollSaveTimerRef.current !== null) {
        window.clearTimeout(scrollSaveTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (externalAccountStatuses) return;
    const isDesktop = isTauriDesktopHost();
    if (!isOpen && !isDesktop) return;
    let cancelled = false;

    const mergeAccountPatch = (
      patch: Record<string, string>,
      preserveLoggedIn = false
    ) => {
      if (cancelled) return;
      setLiveAccountStatuses((prev) => {
        const next: Record<string, string> = { ...(prev ?? {}) };
        for (const [key, val] of Object.entries(patch)) {
          if (preserveLoggedIn && next[key] === "logged_in" && val === "login_required") {
            continue;
          }
          next[key] = val;
        }
        return next;
      });
    };

    const loadAccounts = () => {
      if (isDesktop) {
        void getCredentialStatus()
          .then((credStatus) => {
            mergeAccountPatch(mapCredentialStatusToAccountStates(credStatus), true);
          })
          .catch(() => {
            // ignore and rely on session status query below
          });
      }
      if (isAccountStatusesWired()) {
        void getAccountStatuses()
          .then((list) => {
            const patch: Record<string, string> = {};
            for (const item of list) {
              patch[item.account_id] = item.state;
            }
            mergeAccountPatch(patch, false);
          })
          .catch(() => {
            // ignore and fall back to static registry / local credential status
          });
      }
      void queryOpenGeodata({ dataset: "gee_account_status" })
        .then((geeRes: any) => {
          if (geeRes && geeRes.ok) {
            mergeAccountPatch(
              { gee: geeRes.configured ? "logged_in" : "credentials_missing" },
              false
            );
          }
        })
        .catch(() => {
          // ignore in browser fixture mode
        });
    };

    loadAccounts();
    const onCredentialsChanged = () => loadAccounts();
    window.addEventListener("eostage:credentials-changed", onCredentialsChanged);
    return () => {
      cancelled = true;
      window.removeEventListener("eostage:credentials-changed", onCredentialsChanged);
    };
  }, [isOpen, externalAccountStatuses]);

  const effectiveAccountStatuses = useMemo(() => {
    if (externalAccountStatuses) {
      return {
        gee: "credentials_missing",
        ...externalAccountStatuses,
      };
    }
    return liveAccountStatuses;
  }, [externalAccountStatuses, liveAccountStatuses]);

  // 2. 构造所有 Catalog Items（仅后端支持的真实常规数据源 + 实时账号配置状态）
  const allItems = useMemo(() => {
    const items = buildCatalogItems(availableSources, effectiveAccountStatuses, locale);
    return lockedToGee
      ? items.filter((item) => item.resourceId.startsWith("science.gee."))
      : items;
  }, [availableSources, effectiveAccountStatuses, lockedToGee, locale]);

  // 3. 统计各分类包含条目数
  const categoryCounts = useMemo(
    () => computeCategoryCounts(allItems, recentIds),
    [allItems, recentIds]
  );

  const isOpenScienceMode = !lockedToGee && activeCategory === "open-science";
  const isEgmsMode = !lockedToGee && activeCategory === "egms";
  const isSpecialDiscoveryMode = isOpenScienceMode || isEgmsMode;
  const egmsDefaultBbox: EgmsBbox | null =
    workingBbox &&
    Number.isFinite(workingBbox.west) &&
    Number.isFinite(workingBbox.south) &&
    Number.isFinite(workingBbox.east) &&
    Number.isFinite(workingBbox.north) &&
    workingBbox.west < workingBbox.east &&
    workingBbox.south < workingBbox.north
      ? [workingBbox.west, workingBbox.south, workingBbox.east, workingBbox.north]
      : null;
  const activeScientificFacetCount = useMemo(
    () => countActiveScientificFacets(scientificFacets),
    [scientificFacets]
  );
  const allItemIdSet = useMemo(
    () => new Set(allItems.map((i) => i.resourceId)),
    [allItems]
  );
  const visiblePinnedIds = useMemo(
    () => pinnedIds.filter((id) => allItemIdSet.has(id)),
    [pinnedIds, allItemIdSet]
  );
  const visiblePinnedIdSet = useMemo(() => new Set(visiblePinnedIds), [visiblePinnedIds]);
  const isCrossCategorySearch =
    !lockedToGee && !isSpecialDiscoveryMode && searchQuery.trim().length > 0;
  const showRadarBandFilter =
    !lockedToGee &&
    !isSpecialDiscoveryMode &&
    (RADAR_BAND_FILTER_CATEGORIES.has(activeCategory) || searchQuery.trim().length > 0) &&
    (scientificFacets.sensorFamily === "all" || scientificFacets.sensorFamily === "sar") &&
    scientificFacets.verticalDatum === "all";

  useEffect(() => {
    if (!showRadarBandFilter && bandFilter !== "all") {
      setBandFilter("all");
    }
  }, [showRadarBandFilter, bandFilter]);

  useEffect(() => {
    if (visiblePinnedIds.length === 0 && scientificFacets.pinnedOnly) {
      setScientificFacets((prev) => ({ ...prev, pinnedOnly: false }));
    }
  }, [visiblePinnedIds.length, scientificFacets.pinnedOnly]);

  // 4. 过滤当前条目列表（含科学属性筛选与已固定置顶）
  const filteredItems = useMemo(() => {
    if (isSpecialDiscoveryMode) return [];
    const base = filterCatalogItems(allItems, {
      category: lockedToGee ? "gee-catalog" : activeCategory,
      ignoreCategory: isCrossCategorySearch,
      query: searchQuery,
      band: lockedToGee ? "all" : bandFilter,
      account: lockedToGee ? "all" : accountFilter,
      recentIds,
    });
    const faceted = lockedToGee
      ? base
      : filterByScientificFacets(base, scientificFacets, visiblePinnedIdSet);
    return lockedToGee ? faceted : sortCatalogItemsWithPinned(faceted, visiblePinnedIds);
  }, [
    allItems,
    isSpecialDiscoveryMode,
    lockedToGee,
    activeCategory,
    isCrossCategorySearch,
    searchQuery,
    bandFilter,
    accountFilter,
    recentIds,
    scientificFacets,
    visiblePinnedIdSet,
    visiblePinnedIds,
  ]);

  const comparedItems = useMemo(() => {
    if (compareIds.length === 0) return [];
    const byId = new Map(allItems.map((i) => [i.resourceId, i]));
    return compareIds
      .map((id) => byId.get(id))
      .filter((item): item is CatalogItem => Boolean(item));
  }, [allItems, compareIds]);

  useEffect(() => {
    if (isCompareOpen && comparedItems.length < 2) {
      setIsCompareOpen(false);
    }
  }, [isCompareOpen, comparedItems.length]);

  const categoryShortLabel = (cat: CatalogCategoryKey): string => {
    switch (cat) {
      case "primary-sar":
        return t("panels.catalogModal.radarSar");
      case "primary-optical":
        return t("panels.catalogModal.optical");
      case "primary-dem":
        return t("panels.catalogModal.elevationDem");
      case "primary-thematic":
        return t("panels.catalogModal.thematicAndTiles");
      case "auxiliary-orbit":
        return t("panels.catalogModal.preciseOrbit");
      case "auxiliary-atmospheric":
        return t("panels.catalogModal.atmospheric");
      case "auxiliary-geodesy":
        return t("panels.catalogModal.geodesyAndEvents");
      case "gee-catalog":
        return "GEE";
      case "open-science":
        return t("panels.catalogModal.openScienceNav");
      case "egms":
        return t("panels.catalogModal.egmsNav");
      default:
        return t("panels.catalogModal.primaryAll");
    }
  };

  // 5. 确保高亮项在当前有效列表中（若不在则指向第一个可选条目）
  useEffect(() => {
    if (filteredItems.length === 0) return;
    const exists = filteredItems.some((i) => i.resourceId === highlightedId);
    if (!exists) {
      const firstValid = filteredItems.find((i) => !i.disabled);
      if (firstValid) {
        setHighlightedId(firstValid.resourceId);
      } else {
        setHighlightedId(filteredItems[0].resourceId);
      }
    }
  }, [filteredItems, highlightedId]);

  // 6. 当前选中的高亮条目
  const currentItem = useMemo(
    () =>
      allItems.find((i) => i.resourceId === highlightedId) ||
      filteredItems[0] ||
      allItems[0],
    [allItems, filteredItems, highlightedId]
  );

  // 7. 处理选中确认
  const handleConfirmSelect = (item?: CatalogItem) => {
    const target = item || currentItem;
    if (!target || target.disabled) return;
    recordRecentSourceId(target.resourceId);
    setRecentIds(getRecentSourceIds());
    if (target.resourceId === "science.gee.catalog.v1") {
      updateWorkbenchToolOptions({
        geeAssetId: "ALL",
        geeTheme: "all",
        geeSelectedPresetId: "science.gee.catalog.v1",
      });
      if (!lockedToGee) onSelectSource("science.gee.catalog.v1");
    } else if (target.resourceId.startsWith("science.gee.")) {
      const resolvedGeeAssetId =
        target.geeAssetId ||
        CATALOG_METADATA_REGISTRY[target.resourceId]?.geeAssetId ||
        getWorkbenchToolOptions().geeAssetId ||
        "ALL";
      updateWorkbenchToolOptions({
        geeAssetId: resolvedGeeAssetId,
        geeSelectedPresetId: target.resourceId,
      });
      if (!lockedToGee) onSelectSource("science.gee.catalog.v1");
    } else if (!lockedToGee) {
      onSelectSource(target.resourceId);
    }
    onClose();
  };

  const handleTogglePin = (resourceId: string) => {
    const next = togglePinnedSourceId(resourceId);
    setPinnedIds(next);
    if (next.length === 0 && scientificFacets.pinnedOnly) {
      setScientificFacets((prev) => ({ ...prev, pinnedOnly: false }));
    }
  };

  const handleToggleCompare = (resourceId: string) => {
    setCompareIds((prev) => toggleCompareCandidateId(prev, resourceId));
  };

  const handleJumpPopularChip = (resourceId: string) => {
    const target = allItems.find((i) => i.resourceId === resourceId);
    if (!target) return;
    setSearchQuery("");
    setBandFilter("all");
    setAccountFilter("all");
    setScientificFacets(DEFAULT_SCIENTIFIC_FACET_FILTERS);
    setActiveCategory(target.category);
    setHighlightedId(target.resourceId);
    setIsCompareOpen(false);
  };

  const handleUseCustomGeeAsset = (assetId: string) => {
    const trimmed = assetId.trim();
    if (!trimmed) return;
    updateWorkbenchToolOptions({
      geeAssetId: trimmed,
      geeSelectedPresetId: "science.gee.catalog.v1",
    });
    recordRecentSourceId("science.gee.catalog.v1");
    setRecentIds(getRecentSourceIds());
    if (!lockedToGee) onSelectSource("science.gee.catalog.v1");
    onClose();
  };

  const handleSelectGeePublicEntry = (entry: GeePublicDatasetEntry) => {
    updateWorkbenchToolOptions({
      geeAssetId: entry.assetId,
      geeSelectedPresetId: entry.presetResourceId ?? "science.gee.catalog.v1",
    });
    recordRecentSourceId("science.gee.catalog.v1");
    setRecentIds(getRecentSourceIds());
    if (!lockedToGee) onSelectSource("science.gee.catalog.v1");
    onClose();
  };

  const geeCatalogMatches = useMemo(
    () => filterGeePublicCatalog(geeTheme, searchQuery),
    [geeTheme, searchQuery]
  );

  // 8. 登记顶层模态层（让窄屏地图浮层与先挂载的下载抽屉让位 Esc），并监听路由切换与栈顶键盘交互
  useEffect(() => {
    if (!isOpen) return;
    return markTopModalOpen();
  }, [isOpen]);

  useEffect(() => {
    if (!isOpen || !closeOnHashChange || typeof window === "undefined") return;
    const handleHashChange = () => {
      onCloseRef.current();
    };
    window.addEventListener("hashchange", handleHashChange);
    return () => window.removeEventListener("hashchange", handleHashChange);
  }, [isOpen, closeOnHashChange]);

  useEffect(() => {
    if (!isOpen) return;

    const handleKeyDown = (e: KeyboardEvent) => {
      if (
        e.isComposing ||
        e.keyCode === 229 ||
        e.defaultPrevented ||
        !isTopModalOverlay(overlayIdRef.current!)
      ) return;

      if (e.key === "Escape" && isCompareOpen) {
        e.preventDefault();
        e.stopPropagation();
        setIsCompareOpen(false);
        return;
      }

      if (isSpecialDiscoveryMode || isCompareOpen) return;

      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const currentIdx = filteredItems.findIndex((i) => i.resourceId === highlightedId);
        const nextIdx = getNextSelectableIndex(
          filteredItems,
          currentIdx,
          e.key === "ArrowDown" ? "down" : "up"
        );
        if (nextIdx !== -1 && filteredItems[nextIdx]) {
          setHighlightedId(filteredItems[nextIdx].resourceId);
        }
        return;
      }

      if (e.key === "Enter") {
        e.preventDefault();
        if (currentItem && !currentItem.disabled) {
          handleConfirmSelect(currentItem);
        }
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [isOpen, isCompareOpen, isSpecialDiscoveryMode, filteredItems, highlightedId, currentItem]);

  if (!isOpen) return null;

  const handleJumpToAccountSettings = (targetAccountId: string) => {
    if (typeof window !== "undefined") {
      window.location.hash = `scroll=${targetAccountId}&expand=${targetAccountId}`;
      window.dispatchEvent(
        new window.CustomEvent("eostage:focus-account-card", {
          detail: { accountId: targetAccountId },
        })
      );
    }
    onClose();
    onOpenAccountSettings?.();
  };

  const renderStatusBadge = (item: CatalogItem) => {
    const isGee = item.resourceId.startsWith("science.gee.");
    switch (item.status) {
      case "available": {
        const isFreeDirect = item.accountRequirement === "free" && !isGee;
        const label = isFreeDirect
          ? t("panels.catalogModal.statusFreeReady")
          : t("panels.catalogModal.statusConfiguredReady");
        return (
          <span className="text-xs text-sp-success-text flex items-center gap-1 font-medium shrink-0">
            <span className="inline-block w-1.5 h-1.5 rounded-full bg-sp-success-text" />
            {label}
          </span>
        );
      }
      case "search_only": {
        const hasConfigurableAccount =
          isGee || Boolean(item.requiredAccountIds && item.requiredAccountIds.length > 0);
        const label = isGee
          ? t("panels.catalogModal.statusGeeSearchOnly")
          : hasConfigurableAccount
            ? t("panels.catalogModal.statusCredentialsSearchOnly")
            : item.externalPortalUrl
              ? t("panels.catalogModal.statusPortalSearchOnly")
              : t("panels.catalogModal.statusSearchOnlyNoCreds");
        return (
          <span className="text-xs text-sp-warning-text flex items-center gap-1 font-medium shrink-0">
            <span className="inline-block w-1.5 h-1.5 rounded-full bg-sp-warning-text" />
            {label}
          </span>
        );
      }
      case "account_required": {
        return (
          <span className="text-xs text-sp-text-muted flex items-center gap-1 font-medium shrink-0">
            <span className="inline-block w-1.5 h-1.5 rounded-full bg-sp-text-muted" />
            {t("panels.catalogModal.statusPendingCredentials")}
          </span>
        );
      }
      case "in_progress":
        return (
          <span className="text-xs text-sp-text-muted flex items-center gap-1 font-medium shrink-0">
            <span className="inline-block w-1.5 h-1.5 rounded-full bg-sp-line" />
            {t("panels.catalogModal.statusInProgress")}
          </span>
        );
    }
  };

  const handleCategorySelect = (cat: CatalogCategoryKey) => {
    const nextBandFilter: CatalogBandTag = RADAR_BAND_FILTER_CATEGORIES.has(cat)
      ? bandFilter
      : "all";
    if (nextBandFilter !== bandFilter) {
      setBandFilter(nextBandFilter);
    }
    setIsCompareOpen(false);
    setActiveCategory(cat);
    if (cat === "open-science") {
      if (searchQuery.trim()) {
        setOpenScienceSeedQuery(searchQuery.trim());
      }
      return;
    }
    if (cat === "egms") {
      return;
    }
    const nextFiltered = filterCatalogItems(allItems, {
      category: cat,
      query: searchQuery,
      band: nextBandFilter,
      account: accountFilter,
      recentIds,
    });
    if (nextFiltered.length > 0) {
      const firstSelectable = nextFiltered.find((i) => !i.disabled) ?? nextFiltered[0];
      if (firstSelectable) {
        setHighlightedId(firstSelectable.resourceId);
      }
    }
  };

  const handleNavKeyDown = (e: React.KeyboardEvent, cat: CatalogCategoryKey) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      e.stopPropagation();
      handleCategorySelect(cat);
    }
  };

  const allChipLabel = t("panels.catalogModal.allChip");

  const navItemClass = (cat: CatalogCategoryKey) =>
    cn(
      "h-8 px-2.5 rounded-[8px] flex items-center justify-between gap-2 text-xs cursor-pointer select-none transition-colors duration-fast outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
      activeCategory === cat
        ? "bg-sp-selected text-sp-text font-semibold shadow-xs"
        : "text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
    );

  const chipClass = (active: boolean) =>
    cn(
      "h-6 px-2 text-xs rounded-full cursor-pointer select-none border transition-colors duration-fast flex items-center outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
      active
        ? "bg-sp-selected border-sp-text text-sp-text font-medium"
        : "bg-sp-surface border-sp-line text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
    );

  const currentItemProfile = currentItem ? getSourceScientificProfile(currentItem) : null;

  return (
    <ModalOverlay
      overlayId={overlayIdRef.current}
      className="z-50 sp-modal-backdrop-enter"
      role="dialog"
      aria-modal={true}
      aria-label={t("panels.catalogModal.title")}
      closeOnBackdropClick={true}
      closeOnEscape={!isCompareOpen}
      onClose={onClose}
      transparentBackdrop={true}
    >
      <div
        ref={modalRootRef}
        className="w-[min(94vw,960px)] h-[min(88vh,660px)] bg-sp-surface rounded-[14px] border border-sp-line shadow-[0_20px_60px_-15px_rgba(0,0,0,0.28)] ring-1 ring-black/10 dark:ring-white/10 flex flex-col overflow-hidden sp-modal-panel-enter"
        data-testid="data-source-catalog-modal"
      >
        {/* 顶部搜索框与关闭按钮 */}
        <div className="h-12 px-3 border-b border-sp-line flex items-center gap-2 bg-sp-surface shrink-0">
          <Search className="h-4 w-4 text-sp-text-muted shrink-0" />
          <input
            ref={searchInputRef}
            type="text"
            className="flex-1 bg-transparent text-xs text-sp-text placeholder:text-sp-text-muted outline-none h-full"
            placeholder={t("panels.catalogModal.searchPlaceholder")}
            value={searchQuery}
            onChange={(e) => {
              const val = e.target.value;
              setSearchQuery(val);
              if (isCompareOpen && val.trim()) {
                setIsCompareOpen(false);
              }
              if (isOpenScienceMode && val.trim()) {
                setActiveCategory("primary-all");
              }
            }}
          />
          {searchQuery && (
            <button
              type="button"
              className="p-1 text-sp-text-muted hover:text-sp-text rounded-full hover:bg-sp-hover outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
              onClick={() => setSearchQuery("")}
              title={t("panels.catalogModal.close")}
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}
          <span className="text-xs text-sp-text-muted px-1.5 py-0.5 rounded border border-sp-line bg-sp-surface-muted select-none">
            ESC
          </span>
          <button
            type="button"
            className="p-1 text-sp-text-muted hover:text-sp-text rounded-sp-sm hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
            onClick={onClose}
            aria-label={t("panels.catalogModal.close")}
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* 主体三栏布局 */}
        <div className="flex flex-1 min-h-0 divide-x divide-sp-line">
          {/* 左栏：纯分类导航（lockedToGee 时仅保留 GEE 目录） */}
          <div
            data-testid="catalog-sidebar-nav"
            className="w-[208px] shrink-0 p-2 bg-sp-surface-muted flex flex-col gap-1 overflow-y-auto"
          >
            {!lockedToGee && (
              <>
            {/* 最近使用 */}
            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-recent"
              className={navItemClass("recent")}
              onClick={() => handleCategorySelect("recent")}
              onKeyDown={(e) => handleNavKeyDown(e, "recent")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Clock className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("panels.catalogModal.recent")}</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts.recent}
              </span>
            </div>

            {/* 主数据分组 */}
            <div className="text-xs font-semibold text-sp-text-muted px-2 pt-2.5 pb-1 select-none">
              {t("panels.catalogModal.primary")}
            </div>
            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-primary-all"
              className={navItemClass("primary-all")}
              onClick={() => handleCategorySelect("primary-all")}
              onKeyDown={(e) => handleNavKeyDown(e, "primary-all")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Layers className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("panels.catalogModal.primaryAll")}</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts["primary-all"]}
              </span>
            </div>
            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-primary-sar"
              className={navItemClass("primary-sar")}
              onClick={() => handleCategorySelect("primary-sar")}
              onKeyDown={(e) => handleNavKeyDown(e, "primary-sar")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Radio className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("panels.catalogModal.radarSar")}</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts["primary-sar"]}
              </span>
            </div>
            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-primary-optical"
              className={navItemClass("primary-optical")}
              onClick={() => handleCategorySelect("primary-optical")}
              onKeyDown={(e) => handleNavKeyDown(e, "primary-optical")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Eye className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("panels.catalogModal.optical")}</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts["primary-optical"]}
              </span>
            </div>
            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-primary-dem"
              className={navItemClass("primary-dem")}
              onClick={() => handleCategorySelect("primary-dem")}
              onKeyDown={(e) => handleNavKeyDown(e, "primary-dem")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Mountain className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("panels.catalogModal.elevationDem")}</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts["primary-dem"]}
              </span>
            </div>

            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-primary-thematic"
              className={navItemClass("primary-thematic")}
              onClick={() => handleCategorySelect("primary-thematic")}
              onKeyDown={(e) => handleNavKeyDown(e, "primary-thematic")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Layers className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("panels.catalogModal.thematicAndTiles")}</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts["primary-thematic"]}
              </span>
            </div>

            {/* 辅助数据分组 */}
            <div className="text-xs font-semibold text-sp-text-muted px-2 pt-2.5 pb-1 select-none">
              {t("panels.catalogModal.auxiliary")}
            </div>
            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-auxiliary-orbit"
              className={navItemClass("auxiliary-orbit")}
              onClick={() => handleCategorySelect("auxiliary-orbit")}
              onKeyDown={(e) => handleNavKeyDown(e, "auxiliary-orbit")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Compass className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("panels.catalogModal.preciseOrbit")}</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts["auxiliary-orbit"]}
              </span>
            </div>
            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-auxiliary-atmospheric"
              className={navItemClass("auxiliary-atmospheric")}
              onClick={() => handleCategorySelect("auxiliary-atmospheric")}
              onKeyDown={(e) => handleNavKeyDown(e, "auxiliary-atmospheric")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Cloud className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("panels.catalogModal.atmospheric")}</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts["auxiliary-atmospheric"]}
              </span>
            </div>

            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-auxiliary-geodesy"
              className={navItemClass("auxiliary-geodesy")}
              onClick={() => handleCategorySelect("auxiliary-geodesy")}
              onKeyDown={(e) => handleNavKeyDown(e, "auxiliary-geodesy")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Activity className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">{t("panels.catalogModal.geodesyAndEvents")}</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts["auxiliary-geodesy"]}
              </span>
            </div>
              </>
            )}

            {/* 云端与开放科研数据目录分组 */}
            <div className="text-xs font-semibold text-sp-text-muted px-2 pt-2.5 pb-1 select-none">
              {t("panels.catalogModal.cloudCatalog")}
            </div>
            <div
              role="button"
              tabIndex={0}
              data-testid="catalog-nav-gee"
              className={navItemClass("gee-catalog")}
              onClick={() => handleCategorySelect("gee-catalog")}
              onKeyDown={(e) => handleNavKeyDown(e, "gee-catalog")}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Globe className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                <span className="truncate">Google Earth Engine</span>
              </span>
              <span className="text-xs text-sp-text-muted font-normal shrink-0 tabular-nums">
                {categoryCounts["gee-catalog"] || 0}
              </span>
            </div>

            {!lockedToGee && (
              <>
              <div
                role="button"
                tabIndex={0}
                data-testid="catalog-nav-open-science"
                className={navItemClass("open-science")}
                onClick={() => handleCategorySelect("open-science")}
                onKeyDown={(e) => handleNavKeyDown(e, "open-science")}
              >
                <span className="flex min-w-0 items-center gap-1.5">
                  <BookOpen className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                  <span className="truncate">{t("panels.catalogModal.openScienceNav")}</span>
                </span>
                <span className="text-xs text-sp-text-muted font-normal shrink-0">
                  {t("panels.catalogModal.openScienceNavBadge")}
                </span>
              </div>
              <div
                role="button"
                tabIndex={0}
                data-testid="catalog-nav-egms"
                className={navItemClass("egms")}
                onClick={() => handleCategorySelect("egms")}
                onKeyDown={(e) => handleNavKeyDown(e, "egms")}
              >
                <span className="flex min-w-0 items-center gap-1.5">
                  <Activity className="h-3.5 w-3.5 shrink-0 text-sp-text-muted" />
                  <span className="truncate">{t("panels.catalogModal.egmsNav")}</span>
                </span>
                <span className="text-xs text-sp-text-muted font-normal shrink-0">
                  {t("panels.catalogModal.egmsNavBadge")}
                </span>
              </div>
              </>
            )}

            {lockedToGee && (
              <div className="mx-1 mt-2 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 py-2 text-xs leading-relaxed text-sp-text-muted">
                {t("panels.catalogModal.geeLockedHint")}
              </div>
            )}

          </div>

          {isOpenScienceMode ? (
            <OpenScienceDiscoveryPanel
              initialQuery={openScienceSeedQuery}
              workingBbox={workingBbox}
              mapWorkspaceId={mapWorkspaceId}
              workspaceId={workspaceId}
              invoker={openScienceInvoker}
            />
          ) : isEgmsMode ? (
            <EgmsCatalogPanel
              mapWorkspaceId={mapWorkspaceId}
              downloadWorkspaceId={workspaceId}
              defaultBbox={egmsDefaultBbox}
              aoiGeojson={workingGeometry ?? null}
              className="flex-1 min-h-0 overflow-y-auto rounded-none border-0 p-5"
            />
          ) : isCompareOpen && comparedItems.length >= 2 ? (
            <DatasetComparisonDrawer
              items={comparedItems}
              onClose={() => setIsCompareOpen(false)}
              onRemoveItem={handleToggleCompare}
              onSelectSource={(item) => handleConfirmSelect(item)}
            />
          ) : (
            <>
          {/* 中栏：数据源列表与分组 */}
          <div className="flex-1 min-w-0 flex flex-col bg-sp-surface overflow-hidden">
            {/* 常用快捷筹码与已固定筛选条 */}
            {!lockedToGee && (
              <div
                data-testid="catalog-popular-chips-bar"
                className="shrink-0 px-2.5 py-1.5 border-b border-sp-line bg-sp-surface-muted/40 flex items-center gap-1.5 overflow-x-auto"
              >
                {visiblePinnedIds.length > 0 && (
                  <button
                    type="button"
                    data-testid="catalog-pinned-filter-chip"
                    aria-pressed={Boolean(scientificFacets.pinnedOnly)}
                    onClick={() =>
                      setScientificFacets((prev) => ({
                        ...prev,
                        pinnedOnly: !prev.pinnedOnly,
                      }))
                    }
                    className={cn(chipClass(Boolean(scientificFacets.pinnedOnly)), "shrink-0 gap-1")}
                  >
                    <Pin className="h-3 w-3 shrink-0" />
                    <span>
                      {t("panels.catalogModal.pinnedChip", { count: visiblePinnedIds.length })}
                    </span>
                  </button>
                )}
                <span className="text-xs text-sp-text-muted shrink-0 select-none">
                  {t("panels.catalogModal.popularLabel")}
                </span>
                {POPULAR_CATALOG_CHIPS.map((chip) => {
                  const exists = allItems.some((i) => i.resourceId === chip.resourceId);
                  if (!exists) return null;
                  const active = highlightedId === chip.resourceId;
                  return (
                    <button
                      key={chip.resourceId}
                      type="button"
                      data-testid={`catalog-popular-chip-${chip.resourceId}`}
                      onClick={() => handleJumpPopularChip(chip.resourceId)}
                      className={cn(chipClass(active), "shrink-0 whitespace-nowrap")}
                    >
                      {chip.label[locale]}
                    </button>
                  );
                })}
              </div>
            )}

            {/* 内联横向筛选栏（波段 / 账号 / 可折叠科学属性筛选） */}
            {!lockedToGee && (
              <>
                <div
                  data-testid="catalog-inline-filter-bar"
                  className="shrink-0 px-2.5 py-1.5 border-b border-sp-line bg-sp-surface-muted/25 flex flex-wrap items-center gap-x-3 gap-y-1.5"
                >
                  {showRadarBandFilter && (
                    <div className="flex items-center gap-1.5">
                      <span
                        data-testid="catalog-band-filter-heading"
                        className="text-xs font-medium text-sp-text-muted shrink-0 select-none"
                      >
                        {t("panels.catalogModal.band")}
                      </span>
                      <div
                        data-testid="catalog-band-filter-group"
                        className="flex items-center gap-1"
                      >
                        {(["all", "C", "L", "S"] as CatalogBandTag[]).map((b) => (
                          <button
                            key={b}
                            type="button"
                            data-testid={`catalog-band-chip-${b}`}
                            className={chipClass(bandFilter === b)}
                            onClick={() => setBandFilter(b)}
                          >
                            {b === "all" ? allChipLabel : b}
                          </button>
                        ))}
                      </div>
                    </div>
                  )}

                  <div className="flex items-center gap-1.5">
                    <span className="text-xs font-medium text-sp-text-muted shrink-0 select-none">
                      {t("panels.catalogModal.account")}
                    </span>
                    <div className="flex items-center gap-1">
                      {(["all", "free", "account_required"] as CatalogAccountTag[]).map((a) => (
                        <button
                          key={a}
                          type="button"
                          className={chipClass(accountFilter === a)}
                          onClick={() => setAccountFilter(a)}
                        >
                          {a === "all"
                            ? allChipLabel
                            : a === "free"
                              ? t("panels.catalogModal.free")
                              : t("panels.catalogModal.accountRequired")}
                        </button>
                      ))}
                    </div>
                  </div>

                  <button
                    type="button"
                    data-testid="catalog-scientific-facets-toggle"
                    aria-expanded={facetsExpanded}
                    onClick={() => setFacetsExpanded((v) => !v)}
                    className={cn(
                      "ml-auto h-6 px-2 rounded-full border inline-flex items-center gap-1 text-xs font-medium shrink-0 cursor-pointer select-none transition-colors duration-fast outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                      facetsExpanded || activeScientificFacetCount > 0
                        ? "bg-sp-selected border-sp-text text-sp-text"
                        : "bg-sp-surface border-sp-line text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
                    )}
                  >
                    <SlidersHorizontal className="h-3 w-3 shrink-0 text-sp-text-muted" />
                    <span>{t("panels.catalogModal.scientificFacetsToggle")}</span>
                    {activeScientificFacetCount > 0 && (
                      <span
                        data-testid="catalog-scientific-facets-count"
                        className="px-1.5 py-0 rounded-full bg-sp-surface border border-sp-line text-xs text-sp-text tabular-nums leading-tight"
                      >
                        {activeScientificFacetCount}
                      </span>
                    )}
                    {facetsExpanded ? (
                      <ChevronDown className="h-3.5 w-3.5 text-sp-text-muted shrink-0" />
                    ) : (
                      <ChevronRight className="h-3.5 w-3.5 text-sp-text-muted shrink-0" />
                    )}
                  </button>
                </div>

                {facetsExpanded && (
                  <div
                    data-testid="catalog-scientific-facets-panel"
                    className="shrink-0 px-2.5 py-2 border-b border-sp-line bg-sp-surface-muted/40 flex flex-col gap-1.5"
                  >
                    {/* 高程基准 */}
                    <div className="flex items-start gap-2">
                      <span className="w-[68px] shrink-0 text-xs text-sp-text-muted pt-0.5 leading-snug select-none">
                        {t("panels.catalogModal.facetVerticalDatum")}
                      </span>
                      <div className="flex flex-wrap gap-1 flex-1 min-w-0">
                        {(["all", "egm2008", "egm96", "wgs84_ellipsoid"] as VerticalDatumKind[]).map(
                          (d) => (
                            <button
                              key={d}
                              type="button"
                              data-testid={`catalog-facet-datum-${d}`}
                              className={chipClass(scientificFacets.verticalDatum === d)}
                              onClick={() =>
                                setScientificFacets((prev) => ({ ...prev, verticalDatum: d }))
                              }
                            >
                              {d === "all" ? allChipLabel : formatVerticalDatumBadge(d, locale)}
                            </button>
                          )
                        )}
                      </div>
                    </div>

                    {/* 空间分辨率 */}
                    <div className="flex items-start gap-2">
                      <span className="w-[68px] shrink-0 text-xs text-sp-text-muted pt-0.5 leading-snug select-none">
                        {t("panels.catalogModal.facetResolution")}
                      </span>
                      <div className="flex flex-wrap gap-1 flex-1 min-w-0">
                        {(
                          [
                            { id: "all", label: allChipLabel },
                            { id: "sub_10m", label: t("panels.catalogModal.facetResSub10m") },
                            { id: "10m_30m", label: t("panels.catalogModal.facetRes10to30m") },
                            { id: "30m_250m", label: t("panels.catalogModal.facetRes30to250m") },
                            { id: "coarse_or_vector", label: t("panels.catalogModal.facetResCoarseVector") },
                          ] as Array<{ id: SpatialResolutionTier; label: string }>
                        ).map((r) => (
                          <button
                            key={r.id}
                            type="button"
                            data-testid={`catalog-facet-res-${r.id}`}
                            className={chipClass(scientificFacets.resolutionTier === r.id)}
                            onClick={() =>
                              setScientificFacets((prev) => ({ ...prev, resolutionTier: r.id }))
                            }
                          >
                            {r.label}
                          </button>
                        ))}
                      </div>
                    </div>

                    {/* 开放许可 */}
                    <div className="flex items-start gap-2">
                      <span className="w-[68px] shrink-0 text-xs text-sp-text-muted pt-0.5 leading-snug select-none">
                        {t("panels.catalogModal.facetLicense")}
                      </span>
                      <div className="flex flex-wrap gap-1 flex-1 min-w-0">
                        {(
                          [
                            { id: "all", label: allChipLabel },
                            { id: "open_free", label: t("panels.catalogModal.facetLicenseOpenFree") },
                            { id: "open_account", label: t("panels.catalogModal.facetLicenseOpenAccount") },
                          ] as Array<{ id: CatalogLicenseTier; label: string }>
                        ).map((l) => (
                          <button
                            key={l.id}
                            type="button"
                            data-testid={`catalog-facet-license-${l.id}`}
                            className={chipClass(scientificFacets.licenseTier === l.id)}
                            onClick={() =>
                              setScientificFacets((prev) => ({ ...prev, licenseTier: l.id }))
                            }
                          >
                            {l.label}
                          </button>
                        ))}
                      </div>
                    </div>

                    {/* 传感器家族 */}
                    <div className="flex items-start gap-2">
                      <span className="w-[68px] shrink-0 text-xs text-sp-text-muted pt-0.5 leading-snug select-none">
                        {t("panels.catalogModal.facetSensorFamily")}
                      </span>
                      <div className="flex flex-wrap gap-1 flex-1 min-w-0">
                        {(
                          [
                            { id: "all", label: allChipLabel },
                            { id: "sar", label: t("panels.catalogModal.facetSensorSar") },
                            { id: "optical", label: t("panels.catalogModal.facetSensorOptical") },
                            { id: "dem_altimetry", label: t("panels.catalogModal.facetSensorDemAltimetry") },
                            { id: "atmospheric_climate", label: t("panels.catalogModal.facetSensorAtmoClimate") },
                            { id: "geodesy_vector", label: t("panels.catalogModal.facetSensorGeodesyVector") },
                          ] as Array<{ id: CatalogSensorFamily; label: string }>
                        ).map((s) => (
                          <button
                            key={s.id}
                            type="button"
                            data-testid={`catalog-facet-sensor-${s.id}`}
                            className={chipClass(scientificFacets.sensorFamily === s.id)}
                            onClick={() =>
                              setScientificFacets((prev) => ({ ...prev, sensorFamily: s.id }))
                            }
                          >
                            {s.label}
                          </button>
                        ))}
                      </div>
                    </div>
                  </div>
                )}
              </>
            )}

          <div
            ref={listContainerRef}
            data-testid="catalog-list-scroll-container"
            onScroll={(e) => {
              if (
      !isOpen ||
      lockedToGee ||
      !hydratedForOpen ||
      activeCategory === "open-science" ||
      activeCategory === "egms"
    ) return;
              lastScrollTopRef.current = e.currentTarget.scrollTop;
              if (scrollSaveTimerRef.current !== null) {
                window.clearTimeout(scrollSaveTimerRef.current);
              }
              scrollSaveTimerRef.current = window.setTimeout(() => {
                scrollSaveTimerRef.current = null;
                saveLastCatalogModalState({
                  activeCategory,
                  highlightedId: highlightedId || null,
                  bandFilter,
                  accountFilter,
                  geeTheme,
                  scrollTop: lastScrollTopRef.current,
                });
              }, 120);
            }}
            className="flex-1 min-h-0 p-2 overflow-y-auto flex flex-col gap-1 bg-sp-surface"
          >
            {activeCategory === "gee-catalog" && (
              <div className="flex flex-col gap-2 mb-1.5 shrink-0">
                <div
                  data-testid="catalog-gee-theme-browser"
                  className="p-2.5 rounded-[10px] bg-sp-surface-muted border border-sp-line flex flex-col gap-2"
                >
                  <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5 text-xs">
                    <span className="font-semibold text-sp-text">
                      {t("panels.catalogModal.geeCatalogSectionHeader", {
                        curated: categoryCounts["gee-catalog"] || 0,
                        indexed: geeCatalogMatches.length,
                      })}
                    </span>
                    <span className="text-xs text-sp-text-muted">
                      {t("panels.catalogModal.geeDefaultAllNote")}
                    </span>
                  </div>
                  <div className="flex flex-wrap gap-1">
                    {GEE_CATALOG_THEMES.map((th) => {
                      const active = geeTheme === th.id;
                      return (
                        <button
                          key={th.id}
                          type="button"
                          data-testid={`gee-theme-chip-${th.id}`}
                          onClick={() => setGeeTheme(th.id)}
                          className={chipClass(active)}
                        >
                          {localizeGeeThemeLabel(th.id, th.label, locale)}
                        </button>
                      );
                    })}
                  </div>
                  <div className="max-h-40 overflow-y-auto grid grid-cols-1 gap-1 pr-0.5">
                    {geeCatalogMatches.length === 0 ? (
                      <EmptyState
                        kind="no-results"
                        size="menu"
                        title={
                          searchQuery.trim()
                            ? t("panels.catalogModal.geeNoMatchCustom", { query: searchQuery.trim() })
                            : t("panels.catalogModal.geeNoMatchEmpty")
                        }
                      />
                    ) : (
                      geeCatalogMatches.map((rawEntry) => {
                        const entry = localizeGeeDatasetEntry(rawEntry, locale);
                        const activeGeeAsset = getWorkbenchToolOptions().geeAssetId;
                        const isPicked = activeGeeAsset === entry.assetId;
                        return (
                          <button
                            key={entry.assetId}
                            type="button"
                            data-testid={`gee-public-entry-${entry.assetId.replace(/[^a-zA-Z0-9_-]/g, "_")}`}
                            onClick={() => handleSelectGeePublicEntry(entry)}
                            className={cn(
                              "w-full px-2.5 py-1.5 rounded-[8px] border flex items-center justify-between gap-2 text-left transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                              isPicked
                                ? "border-sp-text bg-sp-selected"
                                : "border-sp-line bg-sp-surface hover:bg-sp-hover"
                            )}
                          >
                            <div className="min-w-0 flex-1">
                              <div className="text-xs font-medium text-sp-text truncate">
                                {entry.title}
                              </div>
                              <div className="text-xs text-sp-text-muted truncate">
                                <span className="font-mono">{entry.assetId}</span>
                                <span> · {entry.resolution} · {entry.era}</span>
                              </div>
                            </div>
                            <span
                              className={cn(
                                "shrink-0 text-xs px-1.5 py-0.5 rounded border whitespace-nowrap",
                                isPicked
                                  ? "bg-sp-accent-fill text-sp-accent-ink border-transparent"
                                  : "bg-sp-surface-muted border-sp-line text-sp-text-secondary"
                              )}
                            >
                              {isPicked ? t("panels.catalogModal.pickedBtn") : t("panels.catalogModal.pickBtn")}
                            </span>
                          </button>
                        );
                      })
                    )}
                  </div>
                </div>

                <div
                  data-testid="catalog-gee-custom-asset-container"
                  className="p-2.5 rounded-[10px] bg-sp-surface-muted border border-sp-line flex flex-col gap-1.5 shrink-0"
                >
                  <div className="flex items-center justify-between text-xs font-medium text-sp-text">
                    <span>{t("panels.catalogModal.customGeeAssetLabel")}</span>
                    <span className="text-xs text-sp-text-muted">
                      {effectiveAccountStatuses?.gee === "logged_in"
                        ? t("panels.catalogModal.geeProjectReadyBadge")
                        : t("panels.catalogModal.geeSearchOnlyBadge")}
                    </span>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <input
                      ref={geeAssetInputRef}
                      type="text"
                      data-testid="gee-custom-asset-id-input"
                      placeholder={t("panels.catalogModal.customGeePlaceholder")}
                      value={customGeeAssetId}
                      onChange={(e) => setCustomGeeAssetId(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.stopPropagation();
                          e.preventDefault();
                          if (customGeeAssetId.trim()) {
                            handleUseCustomGeeAsset(customGeeAssetId.trim());
                          }
                        }
                      }}
                      className="flex-1 h-8 rounded px-2 font-mono text-xs bg-sp-surface border border-sp-line text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                    />
                    <button
                      type="button"
                      data-testid="gee-custom-asset-id-submit-btn"
                      disabled={!customGeeAssetId.trim()}
                      onClick={() => handleUseCustomGeeAsset(customGeeAssetId.trim())}
                      className="h-8 px-3 rounded bg-sp-accent-fill text-sp-accent-ink text-xs font-medium hover:opacity-90 disabled:opacity-40 cursor-pointer shrink-0 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                    >
                      {t("panels.catalogModal.loadBtn")}
                    </button>
                  </div>
                </div>
              </div>
            )}
            {isCrossCategorySearch && filteredItems.length > 0 && (
              <div
                data-testid="catalog-cross-category-banner"
                className="px-2.5 py-1.5 mb-0.5 rounded-[8px] bg-sp-surface-muted border border-sp-line flex items-center justify-between gap-2 text-xs text-sp-text-secondary shrink-0"
              >
                <span className="truncate">
                  {t("panels.catalogModal.searchingAllSources", { count: filteredItems.length })}
                </span>
                <button
                  type="button"
                  onClick={() => {
                    setSearchQuery("");
                    setScientificFacets(DEFAULT_SCIENTIFIC_FACET_FILTERS);
                  }}
                  className="text-xs text-sp-text-muted hover:text-sp-text underline shrink-0 cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary rounded"
                >
                  {t("panels.catalogModal.clearBtn")}
                </button>
              </div>
            )}
            {filteredItems.length === 0 ? (
              <div className="h-full flex flex-col items-center justify-center gap-2.5 px-4 text-center">
                <div className="text-xs text-sp-text-muted">
                  {t("panels.catalogModal.noMatchingSources")}
                </div>
                {(searchQuery.trim().length > 0 ||
                  bandFilter !== "all" ||
                  accountFilter !== "all" ||
                  activeScientificFacetCount > 0 ||
                  Boolean(scientificFacets.pinnedOnly) ||
                  (!lockedToGee && activeCategory !== "primary-all")) && (
                  <button
                    type="button"
                    data-testid="catalog-reset-search-btn"
                    onClick={() => {
                      setSearchQuery("");
                      setBandFilter("all");
                      setAccountFilter("all");
                      setScientificFacets(DEFAULT_SCIENTIFIC_FACET_FILTERS);
                      if (!lockedToGee) {
                        setActiveCategory("primary-all");
                      }
                    }}
                    className="h-7 px-3 rounded-[8px] border border-sp-line bg-sp-surface-muted text-xs text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                  >
                    {lockedToGee
                      ? t("panels.catalogModal.resetSearchFilter")
                      : t("panels.catalogModal.clearFilterViewAll")}
                  </button>
                )}
              </div>
            ) : (
              filteredItems.map((item) => {
                const isSelected = item.resourceId === highlightedId;
                const normalizedCurrentResourceId =
                  activeResourceId === "science.sentinel-2.l1c.v1"
                    ? "science.sentinel-2.l2a.v1"
                    : activeResourceId;
                const activeGeePresetId =
                  normalizedCurrentResourceId === "science.gee.catalog.v1"
                    ? (getWorkbenchToolOptions().geeSelectedPresetId || "science.gee.catalog.v1")
                    : null;
                const isCurrentActive =
                  activeGeePresetId !== null
                    ? item.resourceId === activeGeePresetId
                    : item.resourceId === normalizedCurrentResourceId;
                const itemProfile = getSourceScientificProfile(item);
                const isPinned = visiblePinnedIdSet.has(item.resourceId);
                const isCompared = compareIds.includes(item.resourceId);
                const compareMaxed = !isCompared && compareIds.length >= MAX_COMPARE_SOURCES;

                return (
                  <div
                    key={item.resourceId}
                    data-resource-id={item.resourceId}
                    aria-disabled={item.disabled || undefined}
                    className={cn(
                      "relative p-2.5 rounded-[10px] flex items-center justify-between gap-2.5 select-none transition-colors duration-fast border",
                      isSelected
                        ? "bg-sp-selected border-sp-line shadow-xs"
                        : "border-transparent hover:bg-sp-hover",
                      item.disabled && "opacity-50 cursor-not-allowed hover:bg-transparent"
                    )}
                    onClick={() => {
                      setHighlightedId(item.resourceId);
                    }}
                    onDoubleClick={() => {
                      if (!item.disabled) handleConfirmSelect(item);
                    }}
                  >
                    <button
                      type="button"
                      data-testid={`catalog-select-btn-${item.resourceId}`}
                      disabled={item.disabled}
                      aria-pressed={isSelected}
                      onClick={(e) => {
                        e.stopPropagation();
                        setHighlightedId(item.resourceId);
                      }}
                      onDoubleClick={(e) => {
                        e.stopPropagation();
                        if (!item.disabled) handleConfirmSelect(item);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === " ") {
                          e.preventDefault();
                          setHighlightedId(item.resourceId);
                        } else if (e.key === "Enter" && !item.disabled) {
                          e.preventDefault();
                          e.stopPropagation();
                          handleConfirmSelect(item);
                        }
                      }}
                      className={cn(
                        "flex flex-1 min-w-0 items-center justify-between gap-2.5 text-left rounded-[6px] outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                        item.disabled ? "cursor-not-allowed" : "cursor-pointer"
                      )}
                    >
                      <div className="flex flex-col gap-0.5 min-w-0 flex-1">
                        <div className="flex items-start gap-1.5 flex-wrap">
                          <span className="inline-flex items-start gap-1 min-w-0 max-w-full">
                            <span className="text-xs font-semibold leading-snug text-sp-text">
                              {item.name}
                            </span>
                            {item.supportsOnlineCropping && (
                              <SubsetCornerBadge
                                testId={`catalog-crop-badge-${item.resourceId}`}
                                title={t("panels.catalogModal.onlineClipTitle")}
                                className="h-3.5 w-3.5 shrink-0 -mt-0.5"
                              />
                            )}
                          </span>
                          {itemProfile.verticalDatum && (
                            <span
                              data-testid={`catalog-datum-badge-${item.resourceId}`}
                              className="text-xs px-1.5 py-0 rounded border border-sp-line bg-sp-surface-muted text-sp-text-secondary font-medium shrink-0"
                            >
                              {formatVerticalDatumBadge(itemProfile.verticalDatum, locale)}
                            </span>
                          )}
                          {isCrossCategorySearch && item.category !== activeCategory && (
                            <span className="text-xs px-1.5 py-0.5 rounded-full bg-sp-surface-muted text-sp-text-muted border border-sp-line shrink-0">
                              {categoryShortLabel(item.category)}
                            </span>
                          )}
                          {isCurrentActive && (
                            <span
                              data-testid={`catalog-current-source-badge-${item.resourceId}`}
                              className="text-xs px-1.5 py-0.5 rounded-full bg-sp-surface-muted text-sp-text-secondary border border-sp-line shrink-0"
                            >
                              {t("panels.catalogModal.currentSource")}
                            </span>
                          )}
                        </div>
                        <span className="text-xs text-sp-text-muted truncate">
                          {item.subtitle}
                        </span>
                      </div>
                      <span className="shrink-0">{renderStatusBadge(item)}</span>
                    </button>

                    {!lockedToGee && (
                      <div className="flex items-center gap-1 shrink-0">
                          <button
                            type="button"
                            data-testid={`catalog-pin-btn-${item.resourceId}`}
                            aria-pressed={isPinned}
                            aria-label={
                              isPinned
                                ? t("panels.catalogModal.unpinSource")
                                : t("panels.catalogModal.pinSource")
                            }
                            title={
                              isPinned
                                ? t("panels.catalogModal.unpinSource")
                                : t("panels.catalogModal.pinSource")
                            }
                            onClick={(e) => {
                              e.stopPropagation();
                              handleTogglePin(item.resourceId);
                            }}
                            onKeyDown={(e) => {
                              if (e.key === "Enter" || e.key === " ") {
                                e.stopPropagation();
                              }
                            }}
                            className={cn(
                              "h-6 w-6 rounded-[6px] inline-flex items-center justify-center border transition-colors cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                              isPinned
                                ? "border-sp-text bg-sp-selected text-sp-text"
                                : "border-transparent text-sp-text-muted hover:text-sp-text hover:bg-sp-surface-muted"
                            )}
                          >
                            <Pin className="h-3.5 w-3.5" />
                          </button>
                          <button
                            type="button"
                            data-testid={`catalog-compare-btn-${item.resourceId}`}
                            aria-pressed={isCompared}
                            disabled={compareMaxed}
                            aria-label={
                              isCompared
                                ? t("panels.catalogModal.compareToggleRemove")
                                : compareMaxed
                                  ? t("panels.catalogModal.compareToggleMax")
                                  : t("panels.catalogModal.compareToggleAdd")
                            }
                            title={
                              isCompared
                                ? t("panels.catalogModal.compareToggleRemove")
                                : compareMaxed
                                  ? t("panels.catalogModal.compareToggleMax")
                                  : t("panels.catalogModal.compareToggleAdd")
                            }
                            onClick={(e) => {
                              e.stopPropagation();
                              handleToggleCompare(item.resourceId);
                            }}
                            onKeyDown={(e) => {
                              if (e.key === "Enter" || e.key === " ") {
                                e.stopPropagation();
                              }
                            }}
                            className={cn(
                              "h-6 w-6 rounded-[6px] inline-flex items-center justify-center border transition-colors cursor-pointer disabled:opacity-35 disabled:cursor-not-allowed outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary",
                              isCompared
                                ? "border-sp-text bg-sp-selected text-sp-text"
                                : "border-transparent text-sp-text-muted hover:text-sp-text hover:bg-sp-surface-muted"
                            )}
                          >
                            <Columns2 className="h-3.5 w-3.5" />
                          </button>
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
          </div>

          {/* 右栏：条目详情与置底确认按钮 */}
          <div className="w-[280px] shrink-0 bg-sp-surface flex flex-col overflow-hidden">
            {currentItem ? (
              <>
                <div className="flex-1 min-h-0 p-4 flex flex-col gap-4 overflow-y-auto">
                  <div className="flex flex-col gap-1">
                    <div className="flex items-start justify-between gap-2">
                      <h3 className="text-sm font-semibold text-sp-text m-0 leading-snug">
                        {currentItem.name}
                      </h3>
                      {currentItem.supportsOnlineCropping && (
                        <span
                          data-testid="detail-online-crop-badge"
                          className="inline-flex shrink-0 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface-muted px-1.5 py-0.5 text-xs font-medium text-sp-text-secondary"
                        >
                          <SubsetScissorsIcon className="h-3 w-3" />
                          {t("panels.catalogModal.onlineClipBadge")}
                        </span>
                      )}
                    </div>
                    <p className="text-xs text-sp-text-secondary leading-relaxed m-0 break-words">
                      {currentItem.description}
                    </p>
                  </div>

                  {/* 元数据摘要 */}
                  <div className="p-3 rounded-[10px] bg-sp-surface-muted border border-sp-line flex flex-col gap-1.5 text-xs">
                    {currentItem.satellites && (
                      <div className="flex items-start justify-between gap-2">
                        <span className="text-sp-text-muted shrink-0">
                          {t("panels.catalogModal.metaSatellites")}
                        </span>
                        <span className="text-sp-text font-medium text-right break-words">
                          {currentItem.satellites}
                        </span>
                      </div>
                    )}
                    {currentItem.timeRange && (
                      <div className="flex items-start justify-between gap-2">
                        <span className="text-sp-text-muted shrink-0">
                          {t("panels.catalogModal.metaTime")}
                        </span>
                        <span className="text-sp-text font-medium text-right">
                          {currentItem.timeRange}
                        </span>
                      </div>
                    )}
                    {currentItem.band && (
                      <div className="flex items-start justify-between gap-2">
                        <span className="text-sp-text-muted shrink-0">
                          {t("panels.catalogModal.metaBand")}
                        </span>
                        <span className="text-sp-text font-medium text-right">
                          {currentItem.band}
                        </span>
                      </div>
                    )}
                    {currentItemProfile && (
                      <div className="flex items-start justify-between gap-2">
                        <span className="text-sp-text-muted shrink-0">
                          {t("panels.catalogModal.metaResolution")}
                        </span>
                        <span className="text-sp-text font-medium text-right">
                          {currentItemProfile.resolutionLabel[locale]}
                        </span>
                      </div>
                    )}
                    {currentItemProfile?.verticalDatum && (
                      <div className="flex items-start justify-between gap-2">
                        <span className="text-sp-text-muted shrink-0">
                          {t("panels.catalogModal.metaVerticalDatum")}
                        </span>
                        <span
                          data-testid="detail-vertical-datum-value"
                          className="text-sp-text font-medium text-right"
                        >
                          {formatVerticalDatumBadge(currentItemProfile.verticalDatum, locale)}
                        </span>
                      </div>
                    )}
                    <div className="flex items-start justify-between gap-2">
                      <span className="text-sp-text-muted shrink-0">
                        {t("panels.catalogModal.metaAccount")}
                      </span>
                      <span className="text-sp-text font-medium text-right">
                        {currentItem.accountText}
                      </span>
                    </div>
                    {currentItemProfile && (
                      <div className="flex items-start justify-between gap-2">
                        <span className="text-sp-text-muted shrink-0">
                          {t("panels.catalogModal.metaLicense")}
                        </span>
                        <span className="text-sp-text font-medium text-right">
                          {currentItemProfile.licenseLabel[locale]}
                        </span>
                      </div>
                    )}
                    {currentItem.geeAssetId && (
                      <div className="flex items-start justify-between gap-2">
                        <span className="text-sp-text-muted shrink-0">
                          GEE Asset ID
                        </span>
                        <span className="font-mono text-sp-text font-medium text-right break-all">
                          {currentItem.geeAssetId}
                        </span>
                      </div>
                    )}
                  </div>

                  {/* B9: 凭据/外链引导卡片（区分：软件内可配账号 vs 外部官网单点登录门户） */}
                  {currentItem.status === "search_only" && (() => {
                    const isGeeSource = currentItem.resourceId.startsWith("science.gee.");
                    const configuredAccountIds = currentItem.requiredAccountIds ?? [];
                    const hasInAppAccount = isGeeSource || configuredAccountIds.length > 0;
                    const portalUrl = currentItem.externalPortalUrl?.trim() || "";
                    return (
                    <div
                      data-testid="catalog-credential-guidance-card"
                      className="rounded-sp-md border border-sp-line bg-sp-warning-bg p-3 flex flex-col gap-2 text-xs text-sp-warning-text"
                    >
                      <div className="flex items-start gap-1.5">
                        <AlertCircle className="h-3.5 w-3.5 shrink-0 mt-0.5" />
                        <span className="leading-relaxed">
                          {isGeeSource
                            ? t("panels.catalogModal.geeNeedsCredentialsHint")
                            : hasInAppAccount
                              ? t("panels.catalogModal.sourceSearchOnlyCredentialsHint")
                              : portalUrl
                                ? t("panels.catalogModal.sourcePortalSearchOnlyHint")
                                : t("panels.catalogModal.sourceSearchOnlyNoCredsHint")}
                        </span>
                      </div>
                      {hasInAppAccount ? (
                        <button
                          type="button"
                          data-testid="catalog-open-account-settings-btn"
                          onClick={() =>
                            handleJumpToAccountSettings(
                              isGeeSource ? "gee" : configuredAccountIds[0]
                            )
                          }
                          className="eo-tactile-secondary inline-flex h-7 items-center justify-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 text-xs font-semibold text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                        >
                          <KeyRound className="h-3 w-3" />
                          <span>
                            {isGeeSource
                              ? t("panels.catalogModal.gotoGeeCredentialsBtn")
                              : t("panels.catalogModal.gotoServiceCredentialsBtn")}
                          </span>
                        </button>
                      ) : portalUrl ? (
                        <button
                          type="button"
                          data-testid="catalog-open-external-portal-btn"
                          onClick={() => {
                            void openExternalUrl(portalUrl).catch(() => {});
                          }}
                          className="eo-tactile-secondary inline-flex h-7 items-center justify-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 text-xs font-semibold text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                        >
                          <ExternalLink className="h-3 w-3" />
                          <span>
                            {t("panels.catalogModal.openExternalPortalBtn", {
                              host: (() => {
                                try {
                                  return new URL(portalUrl).hostname;
                                } catch {
                                  return portalUrl;
                                }
                              })(),
                            })}
                          </span>
                        </button>
                      ) : null}
                    </div>
                    );
                  })()}

                  {currentItem.status === "account_required" && (
                    <div
                      data-testid="catalog-credential-guidance-card"
                      className="rounded-sp-md border border-sp-line bg-sp-surface-muted p-3 flex flex-col gap-2 text-xs text-sp-text-secondary"
                    >
                      <span className="leading-relaxed">
                        {t("panels.catalogModal.channelCredentialsNeeded")}
                      </span>
                      <button
                        type="button"
                        data-testid="catalog-open-account-settings-btn"
                        onClick={() =>
                          handleJumpToAccountSettings(
                            currentItem.requiredAccountIds?.[0] || "earthdata"
                          )
                        }
                        className="eo-tactile-secondary inline-flex h-7 items-center justify-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2.5 text-xs font-semibold text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                      >
                        <KeyRound className="h-3 w-3" />
                        <span>{t("panels.catalogModal.gotoDataAccountsBtn")}</span>
                      </button>
                    </div>
                  )}

                  {/* 可筛选条件 */}
                  {currentItem.filters && currentItem.filters.length > 0 && (
                    <div className="flex flex-col gap-1.5">
                      <span className="text-xs font-medium text-sp-text-secondary">
                        {t("panels.catalogModal.applicableFilters")}
                      </span>
                      <div className="flex flex-wrap gap-1.5">
                        {currentItem.filters.map((filter, i) => (
                          <span
                            key={i}
                            className="px-2 py-0.5 rounded-full bg-sp-surface-muted border border-sp-line text-xs text-sp-text-secondary"
                          >
                            {filter}
                          </span>
                        ))}
                      </div>
                    </div>
                  )}

                  {/* 可配套下载 */}
                  {currentItem.companionDownloads && currentItem.companionDownloads.length > 0 && (
                    <div className="flex flex-col gap-1.5">
                      <span className="text-xs font-medium text-sp-text-secondary">
                        {t("panels.catalogModal.companionDownloads")}
                      </span>
                      <div className="flex flex-wrap gap-1.5">
                        {currentItem.companionDownloads.map((comp, i) => (
                          <span
                            key={i}
                            className="px-2 py-0.5 rounded-full bg-sp-surface-muted border border-sp-line text-xs text-sp-text-secondary"
                          >
                            {comp}
                          </span>
                        ))}
                      </div>
                    </div>
                  )}

                  {/* 注意事项 */}
                  {currentItem.usageNotes && currentItem.usageNotes.length > 0 && (
                    <div
                      data-testid="catalog-detail-usage-notes"
                      className="flex flex-col gap-1.5"
                    >
                      <span className="inline-flex items-center gap-1 text-xs font-medium text-sp-text-secondary">
                        <AlertCircle className="h-3.5 w-3.5 shrink-0 text-sp-warning-text" />
                        <span>{t("panels.catalogModal.usageNotes")}</span>
                      </span>
                      <ul className="m-0 list-disc pl-4 rounded-[10px] bg-sp-surface-muted border border-sp-line p-2.5 flex flex-col gap-1 text-xs text-sp-text-secondary leading-relaxed">
                        {currentItem.usageNotes.map((note, i) => (
                          <li key={i}>{note}</li>
                        ))}
                      </ul>
                    </div>
                  )}
                </div>

                {/* 底部常驻确认按钮 */}
                <div className="shrink-0 border-t border-sp-line bg-sp-surface p-3">
                  <button
                    type="button"
                    data-testid="catalog-confirm-use-btn"
                    disabled={currentItem.disabled}
                    className="eo-tactile-primary w-full h-9 rounded-[8px] bg-sp-accent-fill text-sp-accent-ink text-xs font-medium disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer flex items-center justify-center gap-1 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
                    onClick={() => handleConfirmSelect(currentItem)}
                  >
                    <span>{t("panels.catalogModal.useThisSource")}</span>
                    <ChevronRight className="h-3.5 w-3.5" />
                  </button>
                </div>
              </>
            ) : null}
          </div>
            </>
          )}
        </div>

        {/* 底部多数据源对比栏 */}
        {!lockedToGee && !isSpecialDiscoveryMode && !isCompareOpen && comparedItems.length > 0 && (
          <div
            data-testid="catalog-comparison-bar"
            className="shrink-0 h-11 px-3 border-t border-sp-line bg-sp-surface-muted flex items-center justify-between gap-2 text-xs"
          >
            <div className="flex items-center gap-2 min-w-0 overflow-x-auto">
              <span className="font-medium text-sp-text shrink-0 tabular-nums">
                {t("panels.catalogModal.compareBarTitle", { count: comparedItems.length })}
              </span>
              <div className="flex items-center gap-1 min-w-0">
                {comparedItems.map((item) => (
                  <span
                    key={item.resourceId}
                    className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-sp-line bg-sp-surface text-xs text-sp-text-secondary shrink-0"
                  >
                    <span className="truncate max-w-[120px]">{item.name}</span>
                    <button
                      type="button"
                      onClick={() => handleToggleCompare(item.resourceId)}
                      aria-label={t("panels.catalogModal.compareToggleRemove")}
                      className="text-sp-text-muted hover:text-sp-text cursor-pointer"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </span>
                ))}
              </div>
            </div>
            <div className="flex items-center gap-2 shrink-0">
              <button
                type="button"
                data-testid="catalog-clear-comparison-btn"
                onClick={() => setCompareIds([])}
                className="h-7 px-2 rounded-[6px] text-xs text-sp-text-muted hover:text-sp-text hover:bg-sp-hover cursor-pointer outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
              >
                {t("panels.catalogModal.compareBarClear")}
              </button>
              <button
                type="button"
                data-testid="catalog-open-comparison-btn"
                disabled={comparedItems.length < 2}
                title={
                  comparedItems.length < 2
                    ? t("panels.catalogModal.compareBarMinHint")
                    : undefined
                }
                onClick={() => setIsCompareOpen(true)}
                className="h-7 px-3 rounded-[6px] bg-sp-accent-fill text-sp-accent-ink text-xs font-medium hover:opacity-90 disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer inline-flex items-center gap-1 outline-none focus-visible:ring-1 focus-visible:ring-sp-text-secondary"
              >
                <Columns2 className="h-3.5 w-3.5" />
                <span>
                  {t("panels.catalogModal.compareBarAction", { count: comparedItems.length })}
                </span>
              </button>
            </div>
          </div>
        )}
      </div>
    </ModalOverlay>
  );
}
