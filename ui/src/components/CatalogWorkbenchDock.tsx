import {
  ChevronDown,
  ChevronUp,
  Clock3,
  Database,
  Download,
  Eye,
  Files,
  Info,
  Layers3,
  Loader2,
  LockKeyhole,
  MapPinned,
  Pause,
  Play,
} from "lucide-react";
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";

import { Badge } from "@/components/ui/badge";
import { useI18n } from "@/i18n";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { MiddleTruncateText } from "@/components/ui/MiddleTruncateText";
import { Progress } from "@/components/ui/progress";
import type { DemDockProjection, DockPreferences } from "@/lib/catalogDock";
import {
  clampDockHeight,
  scrollTopForProduct,
  virtualRowWindow,
} from "@/lib/catalogDock";
import type { CatalogResultRow, PreviewRuntimeState } from "@/lib/catalogPreview";
import { restrictedSarReason } from "@/lib/catalogPreview";
import type { CoreWorkbenchSourceAttemptProjection } from "@/lib/coreRestoreProjection";
import type { SarProduct } from "@/lib/generated/v3-contracts";
import { catalogSearchCountSummary } from "@/lib/catalogSearchCountSummary";
import { cn } from "@/lib/utils";
import { pageIndexFromScrollTop, scrollTopFromPageIndex } from "@/lib/workspaceViewState";

const CATALOG_ROW_HEIGHT = 72;

export type CatalogWorkbenchDockProps = {
  rows: readonly CatalogResultRow[];
  products: readonly SarProduct[];
  selectedProductKeys: ReadonlySet<string>;
  activeDownloadProductKeys: ReadonlySet<string>;
  pausedDownloadProductKeys: ReadonlySet<string>;
  taskProductKeys: ReadonlySet<string>;
  demTasks: readonly DemDockProjection[];
  preview: PreviewRuntimeState;
  activePreviewProductKey: string | null;
  previewProductLabel: string | null;
  previewSaving?: boolean;
  previewSavedPath?: string | null;
  filterQuery: string;
  pageIndex: number;
  pageSize: number;
  boundedPageMode?: boolean;
  totalCount?: number | null;
  checkedCount?: number | null;
  searchCounts?: {
    targetCount: number | null;
    providerMatchedCount: number | null;
    providerReturnedCount: number | null;
    frozenCandidateCount: number;
    truncated: boolean;
  } | null;
  sourceAttempts?: readonly CoreWorkbenchSourceAttemptProjection[];
  pageBusy?: boolean;
  searchPending?: boolean;
  searchPendingLabel?: string;
  revealProductKey?: string | null;
  revealGeneration?: number;
  preferences: DockPreferences;
  onPreferencesChange: (next: DockPreferences) => void;
  onFilterQueryChange: (value: string) => void;
  onPageIndexChange: (pageIndex: number) => void;
  onActivateProduct: (productKey: string) => void;
  onToggleProduct: (productKey: string, selected: boolean) => void;
  onShowProductInfo: (productKey: string, anchor: DOMRect) => void;
  onHideProductInfo: () => void;
  onCopyProductInfo: (productKey: string) => void;
  onPreviewProduct?: (productKey: string) => void;
  assetDetailProductKeys?: ReadonlySet<string>;
  assetDetailsLoadingProductKey?: string | null;
  onAssetDetailsProduct?: (productKey: string) => void;
  onVisibleProductKeysChange?: (productKeys: readonly string[]) => void;
  onPauseProduct: (productKey: string) => void;
  onResumeProduct: (productKey: string) => void;
  onDownloadProduct: (productKey: string) => void;
  onSelectAll: () => void;
  onClearSelection: () => void;
  onDownloadSelected: () => void;
  showDownloadSelected?: boolean;
  rowDownloadLabel?: string;
  rowDownloadScope?: "full" | "single";
  acquisitionOptions?: ReactNode;
  onClosePreview: () => void;
  onCancelPreview: () => void;
  onRetryPreview?: () => void;
  onSavePreview: () => void;
  onOpenPreviewSaveDirectory: () => void;
  onPauseSelected: () => void;
  onResumeSelected: () => void;
  selectedPausableCount?: number;
  selectedResumableCount?: number;
  showSelectedTaskActions?: boolean;
  taskPaused?: boolean;
  resumeSelectedDisabledReason?: string | null;
  rowDownloadDisabledReason?: string | null;
  downloadBusy?: boolean;
  downloadDisabledReason?: string | null;
};

function stopPropagation(event: { stopPropagation: () => void }) {
  event.stopPropagation();
}

function rowAction(
  row: CatalogResultRow,
  downloading: boolean,
  paused: boolean,
  taskMember: boolean,
  props: Pick<
    CatalogWorkbenchDockProps,
    | "taskPaused"
    | "downloadBusy"
    | "rowDownloadDisabledReason"
    | "onPauseProduct"
    | "onResumeProduct"
    | "onDownloadProduct"
    | "rowDownloadLabel"
    | "rowDownloadScope"
  > & { t: ReturnType<typeof useI18n>["t"] },
) {
  const { t } = props;
  const taskPaused = Boolean(props.taskPaused);
  if (downloading) {
    return (
      <Button
        size="sm"
        variant="outline"
        className="h-8 shrink-0 px-2"
        onClick={(event) => {
          event.stopPropagation();
          props.onPauseProduct(row.provider_product_key);
        }}
        onKeyDown={stopPropagation}
      >
        <Pause className="h-3.5 w-3.5" />
        {t("panels.catalogDock.pauseBtn")}
      </Button>
    );
  }
  if (paused && !taskPaused) {
    return (
      <Button
        size="sm"
        variant="outline"
        className="h-8 shrink-0 px-2"
        onClick={(event) => {
          event.stopPropagation();
          props.onResumeProduct(row.provider_product_key);
        }}
        onKeyDown={stopPropagation}
      >
        <Play className="h-3.5 w-3.5" />
        {t("panels.catalogDock.resumeBtn")}
      </Button>
    );
  }
  if (taskMember) {
    return (
      <Button
        size="sm"
        variant="outline"
        className="h-8 shrink-0 px-2"
        disabled
        title={taskPaused ? t("panels.catalogDock.taskPausedTitle") : t("panels.catalogDock.inTaskTitle")}
      >
        <Clock3 className="h-3.5 w-3.5" />
        {taskPaused ? t("panels.catalogDock.taskPausedBadge") : t("panels.catalogDock.inTaskBadge")}
      </Button>
    );
  }
  if (row.download_restricted) {
    return (
      <Button
        size="sm"
        variant="outline"
        className="h-8 shrink-0 px-2"
        disabled
        title={restrictedSarReason(row.dataset)}
      >
        <LockKeyhole className="h-3.5 w-3.5" />
        {t("panels.catalogDock.restrictedDataBtn")}
      </Button>
    );
  }
  return (
    <Button
      size="sm"
      variant="outline"
      className="h-8 shrink-0 px-2"
      disabled={props.downloadBusy || Boolean(props.rowDownloadDisabledReason)}
      title={
        props.rowDownloadDisabledReason ||
        (props.rowDownloadScope === "full"
          ? t("panels.catalogDock.downloadFullProductTitle")
          : t("panels.catalogDock.downloadOnlyProductTitle"))
      }
      onClick={(event) => {
        event.stopPropagation();
        props.onDownloadProduct(row.provider_product_key);
      }}
      onKeyDown={stopPropagation}
    >
      <Download className="h-3.5 w-3.5" />
      {props.rowDownloadLabel ?? t("panels.catalogDock.downloadBtn")}
    </Button>
  );
}

function sourceProviderLabel(providerId: string): string {
  switch (providerId) {
    case "microsoft.planetary-computer": return "Microsoft Planetary Computer";
    case "element84.earth-search": return "Element 84 Earth Search";
    case "usgs.eros.m2m": return "USGS M2M";
    case "copernicus.dataspace.odata": return "Copernicus Data Space";
    default: return providerId;
  }
}

function sourceFallbackReasonLabel(
  reason: CoreWorkbenchSourceAttemptProjection["fallback_reason"],
  t: ReturnType<typeof useI18n>["t"],
): string {
  switch (reason) {
    case "transient_network": return t("panels.catalogDock.fallbackTransientNetwork");
    case "rate_limited": return t("panels.catalogDock.fallbackRateLimited");
    case "server_error": return t("panels.catalogDock.fallbackServerError");
    default: return t("panels.catalogDock.fallbackRecoverable");
  }
}

function catalogFieldChipClass(label: string, value: string): string {
  if (label !== "Direction") return "border-success/25 bg-success/10 text-success";
  const normalized = value.trim().toUpperCase();
  if (normalized === "ASCENDING" || normalized === "ASC" || value === "升轨" || value === "上昇軌道" || value === "昇交軌道") {
    return "border-[#2563eb]/30 bg-[#2563eb]/10 text-[#2563eb] dark:text-[#93c5fd]";
  }
  if (normalized === "DESCENDING" || normalized === "DESC" || value === "降轨" || value === "下降軌道" || value === "降交軌道") {
    return "border-[#f97316]/30 bg-[#f97316]/10 text-[#ea580c] dark:text-[#fdba74]";
  }
  return "border-border bg-muted/40 text-muted-foreground";
}

export function CatalogWorkbenchDock({
  rows,
  products,
  selectedProductKeys,
  activeDownloadProductKeys,
  pausedDownloadProductKeys,
  taskProductKeys,
  demTasks,
  filterQuery,
  pageIndex,
  pageSize,
  boundedPageMode = false,
  totalCount = null,
  checkedCount = null,
  searchCounts = null,
  sourceAttempts = [],
  pageBusy = false,
  searchPending = false,
  searchPendingLabel,
  revealProductKey = null,
  revealGeneration = 0,
  preferences,
  onPreferencesChange,
  onFilterQueryChange,
  onPageIndexChange,
  onActivateProduct,
  onToggleProduct,
  onShowProductInfo,
  onHideProductInfo,
  onCopyProductInfo,
  onPreviewProduct,
  assetDetailProductKeys,
  assetDetailsLoadingProductKey = null,
  onAssetDetailsProduct,
  onVisibleProductKeysChange,
  onPauseProduct,
  onResumeProduct,
  onDownloadProduct,
  onSelectAll,
  onClearSelection,
  onDownloadSelected,
  showDownloadSelected = true,
  rowDownloadLabel,
  rowDownloadScope,
  acquisitionOptions = null,
  onPauseSelected,
  onResumeSelected,
  selectedPausableCount = 0,
  selectedResumableCount = 0,
  showSelectedTaskActions = false,
  taskPaused = false,
  resumeSelectedDisabledReason = null,
  rowDownloadDisabledReason = null,
  downloadBusy = false,
  downloadDisabledReason = null,
}: CatalogWorkbenchDockProps) {
  const { t } = useI18n();
  const effectiveSearchPendingLabel = searchPendingLabel ?? t("panels.catalogDock.searchPendingDefault");
  const effectiveRowDownloadLabel = rowDownloadLabel ?? t("panels.catalogDock.downloadBtn");
  const dockRef = useRef<HTMLElement | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const lastRevealRef = useRef<string | null>(null);
  const resizeRef = useRef<{
    pointerId: number;
    startY: number;
    startHeight: number;
  } | null>(null);
  const [scrollTop, setScrollTop] = useState(
    () => scrollTopFromPageIndex(pageIndex, pageSize, CATALOG_ROW_HEIGHT),
  );
  const [viewportHeight, setViewportHeight] = useState(1);
  const rowWindow = virtualRowWindow(
    rows.length,
    scrollTop,
    viewportHeight,
    CATALOG_ROW_HEIGHT,
  );
  const visibleRows = rows.slice(rowWindow.start, rowWindow.end);
  const selectedCount = selectedProductKeys.size;
  const boundedTotalCount = typeof totalCount === "number" && Number.isSafeInteger(totalCount) && totalCount >= 0
    ? totalCount
    : rows.length;
  const boundedCheckedCount = typeof checkedCount === "number" && Number.isSafeInteger(checkedCount) && checkedCount >= 0
    ? checkedCount
    : selectedCount;
  const boundedPageCount = Math.max(1, Math.ceil(boundedTotalCount / Math.max(1, pageSize)));
  const boundedPageNumber = Math.min(boundedPageCount, Math.max(1, pageIndex + 1));
  const countSummary = boundedPageMode
    ? catalogSearchCountSummary({
        targetCount: searchCounts?.targetCount ?? null,
        providerMatchedCount: searchCounts?.providerMatchedCount ?? null,
        providerReturnedCount: searchCounts?.providerReturnedCount ?? null,
        frozenCandidateCount: searchCounts?.frozenCandidateCount ?? boundedTotalCount,
        currentPageCount: rows.length,
        checkedCount: boundedCheckedCount,
        truncated: searchCounts?.truncated ?? false,
      })
    : null;
  const hasCatalog = products.length > 0;
  const hasDem = demTasks.length > 0;
  const context = preferences.context === "dem" && hasDem
    ? "dem"
    : hasCatalog
      ? "catalog"
      : hasDem
        ? "dem"
        : "catalog";
  // Report viewport intent only; the owning workbench resolves and caches metadata.
  const visibleProductSignature = JSON.stringify(
    !searchPending && preferences.heightMode !== "collapsed" && context === "catalog"
      ? visibleRows.slice(0, 64).map(row => row.provider_product_key) : [],
  );
  useEffect(() => {
    onVisibleProductKeysChange?.(JSON.parse(visibleProductSignature) as string[]);
  }, [visibleProductSignature, onVisibleProductKeysChange]);
  useEffect(() => () => { onVisibleProductKeysChange?.([]); }, [onVisibleProductKeysChange]);
  const updatePreferences = (patch: Partial<DockPreferences>) => {
    onPreferencesChange({ ...preferences, ...patch, tab: "results" });
  };
  const availableDockHeight = () => {
    const measured = dockRef.current?.parentElement?.clientHeight;
    if (measured && Number.isFinite(measured)) return measured;
    return typeof window === "undefined" ? 620 : Math.max(620, window.innerHeight);
  };
  const availableHeight = availableDockHeight();
  const renderedHeight = preferences.heightMode === "collapsed"
    ? 44
    : clampDockHeight(preferences.heightPx, availableHeight);

  useLayoutEffect(() => {
    const element = listRef.current;
    if (!element) return;
    const update = () => setViewportHeight(Math.max(1, element.clientHeight));
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, [context, preferences.heightMode, preferences.heightPx]);

  useLayoutEffect(() => {
    const nextScrollTop = boundedPageMode
      ? 0
      : scrollTopFromPageIndex(pageIndex, pageSize, CATALOG_ROW_HEIGHT);
    setScrollTop(nextScrollTop);
    if (listRef.current && listRef.current.scrollTop !== nextScrollTop) {
      listRef.current.scrollTop = nextScrollTop;
    }
  }, [boundedPageMode, context, pageIndex, pageSize, preferences.heightMode, preferences.heightPx]);

  useLayoutEffect(() => {
    if (!revealProductKey || !listRef.current) return;
    const revealToken = `${revealGeneration}:${revealProductKey}`;
    if (lastRevealRef.current === revealToken) return;
    const nextScrollTop = scrollTopForProduct(rows, revealProductKey, CATALOG_ROW_HEIGHT);
    if (nextScrollTop === null) return;
    lastRevealRef.current = revealToken;
    listRef.current.scrollTop = nextScrollTop;
    setScrollTop(nextScrollTop);
    if (!boundedPageMode) {
      const nextPageIndex = pageIndexFromScrollTop(
        nextScrollTop,
        pageSize,
        CATALOG_ROW_HEIGHT,
      );
      if (nextPageIndex !== pageIndex) onPageIndexChange(nextPageIndex);
    }
  }, [boundedPageMode, pageIndex, pageSize, revealGeneration, revealProductKey, rows, onPageIndexChange]);

  const finishResize = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    resizeRef.current = null;
  };

  const handleResizeKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    const delta = event.key === "ArrowUp" ? 24 : -24;
    updatePreferences({
      heightMode: "normal",
      heightPx: clampDockHeight(preferences.heightPx + delta, availableDockHeight()),
    });
  };

  return (
    <section
      ref={dockRef}
      data-catalog-workbench-dock
      aria-label={t("panels.catalogDock.dockAria")}
      className="relative z-[730] flex min-h-11 shrink-0 flex-col overflow-hidden border-t border-border bg-background/96 shadow-[0_-8px_28px_rgba(15,23,42,0.12)]"
      style={{ height: renderedHeight }}
    >
      {preferences.heightMode !== "collapsed" && (
        <div
          role="separator"
          aria-label={t("panels.catalogDock.resizeAria")}
          aria-orientation="horizontal"
          aria-valuemin={180}
          aria-valuemax={Math.max(180, availableHeight - 160)}
          aria-valuenow={renderedHeight}
          tabIndex={0}
          className="absolute inset-x-0 top-0 z-20 h-2 cursor-ns-resize touch-none bg-transparent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          onPointerDown={(event) => {
            event.preventDefault();
            event.currentTarget.setPointerCapture(event.pointerId);
            resizeRef.current = {
              pointerId: event.pointerId,
              startY: event.clientY,
              startHeight: renderedHeight,
            };
          }}
          onPointerMove={(event) => {
            const drag = resizeRef.current;
            if (!drag || drag.pointerId !== event.pointerId) return;
            updatePreferences({
              heightMode: "normal",
              heightPx: clampDockHeight(
                drag.startHeight + drag.startY - event.clientY,
                availableDockHeight(),
              ),
            });
          }}
          onPointerUp={finishResize}
          onPointerCancel={finishResize}
          onLostPointerCapture={() => {
            resizeRef.current = null;
          }}
          onKeyDown={handleResizeKeyDown}
        />
      )}
      <header className="flex h-11 shrink-0 items-center gap-2 border-b border-border/70 px-2.5">
        <Layers3 className="h-4 w-4 shrink-0 text-primary" />
        <span className="truncate text-xs font-semibold">
          {context === "catalog" ? t("panels.catalogDock.catalogResultsTitle") : t("panels.catalogDock.demResultsTitle")}
        </span>
        {hasCatalog && (
          boundedPageMode && countSummary ? (
            <div data-search-count-summary className="flex min-w-0 items-center gap-1 text-[11px]">
              {countSummary.target && (
                <Badge variant="neutral" data-search-count="target" data-testid="scope-target">{countSummary.target}</Badge>
              )}
              {countSummary.matched && (
                <Badge variant="neutral" data-search-count="matched" data-testid="scope-matched">{countSummary.matched}</Badge>
              )}
              <Badge variant="neutral" data-search-count="frozen" data-testid="scope-frozen">{countSummary.frozen}</Badge>
              <Badge variant="neutral" data-search-count="current" data-testid="scope-current">{countSummary.current}</Badge>
              <Badge variant="success" data-search-count="selected" data-testid="scope-selected">{countSummary.selected}</Badge>
            </div>
          ) : <Badge variant="neutral">{t("panels.catalogDock.productRatioBadge", { shown: rows.length, total: products.length })}</Badge>
        )}
        {hasCatalog && sourceAttempts.length > 1 && (
          <details className="relative shrink-0 text-[11px]" data-source-attempts>
            <summary
              data-testid="source-attempts-summary"
              className="cursor-pointer list-none rounded-md border border-border bg-muted/35 px-2 py-1 text-muted-foreground hover:bg-muted"
              title={t("panels.catalogDock.sourceAttemptsTitle")}
            >
              {t("panels.catalogDock.sourceSwitchCount", { count: sourceAttempts.length - 1 })}
            </summary>
            <div className="absolute left-0 top-full z-40 mt-1 w-80 rounded-md border border-border bg-popover p-2 shadow-lg">
              <div className="mb-1 font-medium text-foreground">{t("panels.catalogDock.sourceTraceHeading")}</div>
              <div className="space-y-1">
                {sourceAttempts.map((attempt, index) => (
                  <div key={`${attempt.provider_id}:${attempt.native_collection_id}:${index}`} className="rounded border border-border/60 px-2 py-1">
                    <div className="truncate font-medium text-foreground" title={`${attempt.provider_id} · ${attempt.native_collection_id}`}>
                      {sourceProviderLabel(attempt.provider_id)} · {attempt.native_collection_id}
                    </div>
                    <div className="text-muted-foreground">
                      {attempt.outcome === "succeeded"
                        ? t("panels.catalogDock.attemptSucceeded")
                        : t("panels.catalogDock.attemptSwitched", { reason: sourceFallbackReasonLabel(attempt.fallback_reason, t) })}
                    </div>
                  </div>
                ))}
              </div>
            </div>
          </details>
        )}
        {!boundedPageMode && selectedCount > 0 && <Badge variant="success">{t("panels.catalogDock.selectedCountBadge", { count: selectedCount })}</Badge>}
        {hasDem && <Badge variant="neutral">DEM {demTasks.length}</Badge>}
        <div className="ml-auto flex shrink-0 items-center gap-1">
          {hasCatalog && hasDem && (
            <div className="mr-1 flex rounded-md border bg-muted/40 p-0.5 text-[11px]">
              <button
                type="button"
                className={cn("rounded px-2 py-1", context === "catalog" && "bg-background font-medium shadow-sm")}
                onClick={() => updatePreferences({ context: "catalog" })}
              >
                {t("panels.catalogDock.tabCatalog")}
              </button>
              <button
                type="button"
                className={cn("rounded px-2 py-1", context === "dem" && "bg-background font-medium shadow-sm")}
                onClick={() => updatePreferences({ context: "dem" })}
              >
                {t("panels.catalogDock.tabDem")}
              </button>
            </div>
          )}
          <button
            type="button"
            aria-label={preferences.heightMode === "collapsed" ? t("panels.catalogDock.expandDock") : t("panels.catalogDock.collapseDock")}
            title={preferences.heightMode === "collapsed" ? t("panels.catalogDock.expandDock") : t("panels.catalogDock.collapseDock")}
            className="grid h-8 w-8 place-items-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
            onClick={() => updatePreferences({
              heightMode: preferences.heightMode === "collapsed" ? "normal" : "collapsed",
            })}
          >
            {preferences.heightMode === "collapsed"
              ? <ChevronUp className="h-4 w-4" />
              : <ChevronDown className="h-4 w-4" />}
          </button>
        </div>
      </header>

      {preferences.heightMode !== "collapsed" && context === "catalog" && (
        <div className="flex min-h-0 flex-1">
          <div className="flex min-w-0 flex-1 flex-col">
          <div className="flex h-10 shrink-0 items-center gap-1.5 border-b border-border/60 px-2 text-xs">
            <Input
              value={filterQuery}
              onChange={(event) => onFilterQueryChange(event.currentTarget.value)}
              aria-label={boundedPageMode ? t("panels.catalogDock.filterFrozenAria") : t("panels.catalogDock.filterCatalogAria")}
              placeholder={boundedPageMode ? t("panels.catalogDock.filterFrozenPlaceholder") : t("panels.catalogDock.filterCatalogPlaceholder")}
              className="mr-auto h-7 min-w-[220px] max-w-[520px] flex-1 text-xs"
            />
            {filterQuery.trim() && (
              <Button size="sm" variant="ghost" className="h-7 px-2" onClick={() => onFilterQueryChange("")}>
                {t("panels.catalogDock.clearFilter")}
              </Button>
            )}
            <Button size="sm" variant="outline" className="h-7" onClick={onSelectAll} disabled={pageBusy}>
              {t("panels.catalogDock.selectAll")}
            </Button>
            <Button size="sm" variant="outline" className="h-7" onClick={onClearSelection} disabled={pageBusy}>
              {t("panels.catalogDock.resetSelection")}
            </Button>
            {showSelectedTaskActions && (
              <>
                <Button
                  size="sm"
                  variant="outline"
                  className="h-7"
                  onClick={onPauseSelected}
                  disabled={selectedPausableCount === 0}
                  title={selectedPausableCount > 0 ? t("panels.catalogDock.pauseSelectedTitle") : t("panels.catalogDock.pauseSelectedDisabledTitle")}
                >
                  <Pause className="h-3.5 w-3.5" />
                  {t("panels.catalogDock.pauseSelectedBtn")}{selectedPausableCount > 0 ? ` (${selectedPausableCount})` : ""}
                </Button>
                <Button
                  size="sm"
                  variant="outline"
                  className="h-7"
                  onClick={onResumeSelected}
                  disabled={selectedResumableCount === 0 || Boolean(resumeSelectedDisabledReason)}
                  title={resumeSelectedDisabledReason || t("panels.catalogDock.resumeSelectedTitle")}
                >
                  <Play className="h-3.5 w-3.5" />
                  {t("panels.catalogDock.resumeSelectedBtn")}{selectedResumableCount > 0 ? ` (${selectedResumableCount})` : ""}
                </Button>
              </>
            )}
            {acquisitionOptions}
            {showDownloadSelected && (
              <Button
                size="sm"
                className="h-7"
                onClick={onDownloadSelected}
                disabled={downloadBusy || (boundedPageMode ? boundedCheckedCount === 0 : selectedCount === 0) || Boolean(downloadDisabledReason)}
                title={downloadDisabledReason || t("panels.catalogDock.downloadSelectedTitle")}
              >
                {downloadBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin motion-reduce:animate-none" /> : <Download className="h-3.5 w-3.5" />}
                {t("panels.catalogDock.downloadSelectedBtn")}
              </Button>
            )}
          </div>
          {boundedPageMode && (
            <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border/60 px-2 py-1.5 text-[11px] text-muted-foreground">
              <span>
                {t("panels.catalogDock.boundedSummaryLine", {
                  page: boundedPageNumber,
                  pages: boundedPageCount,
                  current: countSummary?.current ?? t("panels.catalogDock.currentShownCount", { count: rows.length }),
                  frozen: countSummary?.frozen ?? t("panels.catalogDock.loadedTotalCount", { count: boundedTotalCount }),
                  selected: countSummary?.selected ?? t("panels.catalogDock.checkedCount", { count: boundedCheckedCount }),
                })}
              </span>
              <div className="flex items-center gap-1">
                <Button
                  size="sm"
                  variant="outline"
                  className="h-7 px-2"
                  aria-label={t("panels.catalogDock.prevPage")}
                  disabled={pageBusy || boundedPageNumber <= 1}
                  onClick={() => onPageIndexChange(boundedPageNumber - 2)}
                >
                  {t("panels.catalogDock.prevPage")}
                </Button>
                <Input
                  type="number"
                  min={1}
                  max={boundedPageCount}
                  value={boundedPageNumber}
                  aria-label={t("panels.catalogDock.pageNumberAria")}
                  className="h-7 w-16 px-2 text-center"
                  disabled={pageBusy}
                  onChange={(event) => {
                    const value = Number(event.currentTarget.value);
                    if (!Number.isSafeInteger(value)) return;
                    onPageIndexChange(Math.min(boundedPageCount, Math.max(1, value)) - 1);
                  }}
                />
                <span>/ {boundedPageCount}</span>
                <Button
                  size="sm"
                  variant="outline"
                  className="h-7 px-2"
                  aria-label={t("panels.catalogDock.nextPage")}
                  disabled={pageBusy || boundedPageNumber >= boundedPageCount}
                  onClick={() => onPageIndexChange(boundedPageNumber)}
                >
                  {t("panels.catalogDock.nextPage")}
                </Button>
              </div>
            </div>
          )}
          {searchPending && (
            <div className="flex shrink-0 items-center gap-2 border-b border-primary/20 bg-primary/5 px-3 py-2 text-xs text-muted-foreground" data-catalog-search-pending>
              <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin motion-reduce:animate-none" />
              <span className="whitespace-normal break-words">{effectiveSearchPendingLabel}</span>
            </div>
          )}
          <div
            ref={listRef}
            className="min-h-0 flex-1 overflow-auto"
            onScroll={(event) => {
              const nextScrollTop = event.currentTarget.scrollTop;
              setScrollTop(nextScrollTop);
              if (boundedPageMode) return;
              const nextPageIndex = pageIndexFromScrollTop(
                nextScrollTop,
                pageSize,
                CATALOG_ROW_HEIGHT,
              );
              if (nextPageIndex !== pageIndex) onPageIndexChange(nextPageIndex);
            }}
          >
            {!searchPending && rows.length === 0 ? (
              <div className="grid h-full min-h-20 place-items-center px-4 text-center text-xs text-muted-foreground">
                {products.length === 0
                  ? t("panels.catalogDock.emptyCatalogNoProducts")
                  : t("panels.catalogDock.emptyCatalogNoMatches")}
              </div>
            ) : null}
            <div className="relative min-w-[820px]" style={{ height: rowWindow.totalHeight }}>
              {visibleRows.map((row, index) => {
                const top = (rowWindow.start + index) * CATALOG_ROW_HEIGHT;
                const downloading = activeDownloadProductKeys.has(row.provider_product_key);
                const paused = pausedDownloadProductKeys.has(row.provider_product_key);
                const taskMember = taskProductKeys.has(row.provider_product_key);
                return (
                  <div
                    key={row.provider_product_key}
                    role="button"
                    tabIndex={0}
                    aria-current={row.active ? "true" : undefined}
                    className={cn(
                      "absolute left-0 right-0 flex h-[72px] cursor-pointer items-center gap-2 border-b-2 border-border/70 bg-background px-2 py-1 text-xs hover:bg-muted/35 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                      row.active && "bg-primary/10 ring-1 ring-inset ring-primary/30",
                    )}
                    style={{ transform: `translateY(${top}px)` }}
                    onClick={() => onActivateProduct(row.provider_product_key)}
                    onKeyDown={(event) => {
                      if (event.target !== event.currentTarget) return;
                      if (event.key === "Enter" || event.key === " ") {
                        event.preventDefault();
                        onActivateProduct(row.provider_product_key);
                      }
                    }}
                  >
                    <span
                      className="inline-flex shrink-0 items-center"
                      onClick={stopPropagation}
                      onKeyDown={stopPropagation}
                    >
                      <Checkbox
                        checked={row.selected}
                        aria-label={t("panels.catalogDock.selectProductAria", { name: row.display_name })}
                        onChange={(event) => onToggleProduct(row.provider_product_key, event.currentTarget.checked)}
                      />
                    </span>
                    <div className="min-w-0 flex-1 self-stretch">
                      <div className="flex h-7 min-w-0 items-center gap-1.5">
                        <MiddleTruncateText
                          text={row.display_name}
                          className="min-w-0 flex-1 font-mono text-[13px] font-semibold"
                        />
                        <button
                          type="button"
                          aria-label={t("panels.catalogDock.previewProductAria", { name: row.display_name })}
                          title={onPreviewProduct ? t("panels.catalogDock.previewProductTitle") : t("panels.catalogDock.previewProductDisabledTitle")}
                          disabled={!onPreviewProduct}
                          className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:cursor-not-allowed disabled:opacity-40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                          onClick={(event) => {
                            event.stopPropagation();
                            onPreviewProduct?.(row.provider_product_key);
                          }}
                          onKeyDown={stopPropagation}
                        >
                          <Eye className="h-3.5 w-3.5" />
                        </button>
                        <button
                          type="button"
                          aria-label={t("panels.catalogDock.metadataProductAria", { name: row.display_name })}
                          title={t("panels.catalogDock.metadataProductTitle")}
                          className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                          onMouseEnter={(event) => onShowProductInfo(row.provider_product_key, event.currentTarget.getBoundingClientRect())}
                          onMouseLeave={onHideProductInfo}
                          onFocus={(event) => onShowProductInfo(row.provider_product_key, event.currentTarget.getBoundingClientRect())}
                          onBlur={onHideProductInfo}
                          onClick={(event) => {
                            event.stopPropagation();
                            onCopyProductInfo(row.provider_product_key);
                          }}
                          onKeyDown={stopPropagation}
                        >
                          <Info className="h-3.5 w-3.5" />
                        </button>
                        {assetDetailProductKeys?.has(row.provider_product_key) && onAssetDetailsProduct && (
                          <button
                            type="button"
                            aria-label={t("panels.catalogDock.assetDetailsAria", { name: row.display_name })}
                            title={t("panels.catalogDock.assetDetailsTitle")}
                            disabled={assetDetailsLoadingProductKey === row.provider_product_key}
                            className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:cursor-wait disabled:opacity-60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                            onClick={(event) => {
                              event.stopPropagation();
                              onAssetDetailsProduct(row.provider_product_key);
                            }}
                            onKeyDown={stopPropagation}
                          >
                            {assetDetailsLoadingProductKey === row.provider_product_key
                              ? <Loader2 className="h-3.5 w-3.5 animate-spin motion-reduce:animate-none" />
                              : <Files className="h-3.5 w-3.5" />}
                          </button>
                        )}
                        {row.asset_summary && (
                          <span className="flex shrink-0 items-center gap-1 text-[11px] text-muted-foreground" title={row.asset_summary}>
                            <Files className="h-3.5 w-3.5" />
                            {row.asset_summary}
                          </span>
                        )}
                      </div>
                      <div className="flex h-7 min-w-0 items-center gap-1 overflow-hidden text-[12px]">
                        <span className={cn("shrink-0 rounded-md border border-success/25 bg-success/10 px-1.5 py-0.5 font-medium text-success", row.kind === "optical" && "whitespace-nowrap text-center")} title={t("panels.catalogDock.platformTitle", { platform: row.platform })}>{row.platform}</span>
                        {row.download_restricted && (
                          <span className="flex shrink-0 items-center gap-1 rounded-md border border-warning/30 bg-warning/10 px-1.5 py-0.5 font-medium text-warning" title={restrictedSarReason(row.dataset)}>
                            <LockKeyhole className="h-3 w-3" />
                            {t("panels.catalogDock.restrictedBadge")}
                          </span>
                        )}
                        <span className={cn("shrink-0 rounded-md border border-success/25 bg-success/10 px-1.5 py-0.5 font-medium text-success", row.kind === "optical" && "whitespace-nowrap text-center")} title={t("panels.catalogDock.processingLevelTitle", { level: row.processing_level })}>{row.processing_level}</span>
                        <span className={cn("max-w-[190px] shrink truncate rounded-md border border-success/20 bg-success/10 px-1.5 py-0.5 font-mono font-medium text-success", row.kind === "optical" && "max-w-none shrink-0 whitespace-nowrap text-center")} title={row.acquisition_time}>{row.acquisition_time}</span>
                        {(row.file_size_label || row.kind === "optical") && (
                          <span className={cn("shrink-0 rounded-md border border-success/20 bg-success/10 px-1.5 py-0.5 font-mono font-medium text-success", row.kind === "optical" && "whitespace-nowrap text-center")} title={row.file_size_title ?? t("panels.catalogDock.remoteFileSizeTitle", { size: row.file_size_label ?? t("panels.catalogDock.unknownValue") })}>
                            {row.file_size_label ?? "—"}
                          </span>
                        )}
                        {row.domain_field_cells.map((cell) => (
                          <span key={cell.label} className={cn(
                            "shrink-0 rounded-md border px-1.5 py-0.5 font-medium",
                            catalogFieldChipClass(cell.label, cell.value),
                            row.kind === "optical" && "whitespace-nowrap text-center",
                          )} title={`${cell.label}: ${cell.value}`}>
                            {row.kind === "sar" && (cell.label === "Direction" || cell.label === "Polarization")
                              ? cell.value
                              : `${cell.label} ${cell.value}`}
                          </span>
                        ))}
                        {!row.footprint_available && (
                          <span className="flex shrink-0 items-center gap-1 rounded-md border px-1.5 py-0.5 text-muted-foreground">
                            <MapPinned className="h-3 w-3" />
                            {t("panels.catalogDock.noFootprintBadge")}
                          </span>
                        )}
                      </div>
                    </div>
                    {rowAction(row, downloading, paused, taskMember, {
                      taskPaused,
                      downloadBusy,
                      rowDownloadDisabledReason,
                      onPauseProduct,
                      onResumeProduct,
                      onDownloadProduct,
                      rowDownloadLabel: effectiveRowDownloadLabel,
                      rowDownloadScope,
                      t,
                    })}
                  </div>
                );
              })}
            </div>
          </div>
          </div>
        </div>
      )}

      {preferences.heightMode !== "collapsed" && context === "dem" && (
        <div className="min-h-0 flex-1 overflow-auto p-2">
          {demTasks.length === 0 ? (
            <div className="grid h-full min-h-20 place-items-center text-xs text-muted-foreground">
              {t("panels.catalogDock.emptyDemTasks")}
            </div>
          ) : (
            <div className="grid gap-2 lg:grid-cols-2">
              {demTasks.map((task) => (
                <article key={task.task_id} className="rounded-md border bg-muted/20 p-2 text-xs">
                  <div className="flex items-center gap-2">
                    <Database className="h-3.5 w-3.5 shrink-0 text-primary" />
                    <span className="min-w-0 flex-1 truncate font-medium" title={task.name}>{task.name}</span>
                    <Badge variant={task.error ? "warning" : task.state === "finished" ? "success" : "neutral"}>{task.state}</Badge>
                  </div>
                  <div className="mt-1 flex min-w-0 items-center gap-2 font-mono text-[11px] text-muted-foreground">
                    <span className="min-w-0 flex-1 truncate" title={task.remote_source_summary}>{task.remote_source_summary}</span>
                    <span className="shrink-0">{task.bbox_summary}</span>
                  </div>
                  <div className="mt-2"><Progress value={task.progress.percent} indeterminate={!task.progress.determinate} /></div>
                  <div className="mt-1 flex gap-3 text-[11px] text-muted-foreground">
                    <span>{task.progress.percent == null ? t("panels.catalogDock.totalPending") : `${task.progress.percent}%`}</span>
                    <span className="min-w-0 flex-1 truncate" title={task.current_stage}>{task.current_stage}</span>
                  </div>
                  {task.artifacts.length > 0 && (
                    <div className="mt-2 flex min-w-0 flex-wrap gap-1 border-t pt-1.5 text-[11px]">
                      {task.artifacts.map((artifact) => (
                        <span key={`${task.task_id}:${artifact.kind}`} className="max-w-full truncate rounded border px-1.5 py-0.5" title={artifact.path}>
                          {artifact.label}
                        </span>
                      ))}
                    </div>
                  )}
                  {task.error && <div className="mt-1 break-words text-destructive" title={task.error}>{task.error}</div>}
                </article>
              ))}
            </div>
          )}
        </div>
      )}
    </section>
  );
}
