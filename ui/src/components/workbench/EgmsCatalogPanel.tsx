import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  AlertTriangle,
  Columns2,
  Compass,
  Download,
  Info,
  Layers,
  Loader2,
  MapPin,
  Search,
  ShieldCheck,
} from "lucide-react";
import { useI18n, type MessageKey } from "@/i18n";
import { cn } from "@/lib/utils";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { SpSelect } from "@/components/ui/SpSelect";
import {
  COMMUNITY_MIRROR_PROVENANCE,
  EGMS_ATTRIBUTION,
  OFFICIAL_EGMS_PROVENANCE,
  egmsDownloadTile,
  egmsSearchTiles,
  extractEgmsErrorCode,
  type EgmsBbox,
  type EgmsDownloadTileRequest,
  type EgmsDownloadTileResult,
  type EgmsLevel,
  type EgmsOrthoComponent,
  type EgmsRelease,
  type EgmsSearchTilesResponse,
  type EgmsTileHit,
} from "@/lib/egmsBridge";
import {
  unifiedMapLayerStore,
  type UnifiedMapLayerStore,
} from "@/lib/mapLayers/unifiedMapLayerStore";
import {
  upsertEgmsDeckLayer,
  type EgmsDatasetPayload,
} from "@/lib/mapLayers/egmsDeckAdapter";
import type { MapWorkspaceId, UnifiedMapLayer } from "@/lib/mapLayers/unifiedTypes";

const ACTIVE_RELEASES: readonly EgmsRelease[] = ["2020-2025", "2020-2024"];
const ARCHIVED_RELEASES: readonly EgmsRelease[] = ["2019-2023", "2018-2022", "2015-2021"];
const ALL_RELEASES: readonly EgmsRelease[] = [...ACTIVE_RELEASES, ...ARCHIVED_RELEASES];
const EGMS_LEVELS: readonly EgmsLevel[] = ["L2a", "L2b", "L3"];

const KNOWN_PANEL_ERROR_CODES = new Set([
  "EGMS_CREDENTIAL_REQUIRED",
  "EGMS_CREDENTIAL_INVALID",
  "EGMS_CREDENTIAL_UNAVAILABLE",
  "EGMS_AUTH_FAILED",
  "EGMS_INVALID_REQUEST",
  "EGMS_BLOCKED_URL",
  "EGMS_FILE_TOO_LARGE",
  "EGMS_UPSTREAM_ERROR",
  "EGMS_WORKSPACE_UNAVAILABLE",
  "EGMS_SYMLINK_REJECTED",
  "EGMS_INVALID_ARCHIVE",
  "EGMS_UNSAFE_ZIP_ENTRY",
  "EGMS_ZIP_BOMB_REJECTED",
  "EGMS_INVALID_FILENAME",
  "EGMS_IO_ERROR",
  "CREDENTIAL_STORE_UNAVAILABLE",
  "DL004",
]);

export interface EgmsCatalogPanelProps {
  /** Frontend `unifiedMapLayerStore` workspace key (e.g. `"manual"` or `"agent:<session>"`). */
  mapWorkspaceId?: MapWorkspaceId;
  /**
   * Optional backend SQLite V2 workspace ID (`ws-*`).
   * When omitted/empty, `workspace_id` is NOT sent to `egms_download_tile` so
   * Rust resolves the active workspace via `resolve_active_workspace_id_for_aoi`.
   */
  downloadWorkspaceId?: string | null;
  /** Optional live WGS84 bbox synced from the active workbench AOI. */
  defaultBbox?: EgmsBbox | null;
  /** Optional exact GeoJSON AOI (Polygon / MultiPolygon with holes). */
  aoiGeojson?: Record<string, unknown> | null;
  store?: UnifiedMapLayerStore;
  className?: string;
  onTileDownloaded?: (result: EgmsDownloadTileResult, tile: EgmsTileHit) => void;
  onAddToMap?: (tile: EgmsTileHit, layer?: UnifiedMapLayer) => void;
  /**
   * Optional callback for swipe-comparing a swipe-eligible raster counterpart.
   * Because Deck.gl point/grid overlays have `swipeEligible: false`, the button
   * stays disabled unless `swipeEligible` is explicitly `true`.
   */
  onSwipeCompare?: (tile: EgmsTileHit) => void;
  swipeEligible?: boolean;
  /** Optional parser hook producing point/grid samples to add directly to `unifiedMapLayerStore`. */
  resolveTileDataset?: (tile: EgmsTileHit) => EgmsDatasetPayload | null;
}

type ParsedBboxState =
  | { kind: "empty" }
  | { kind: "invalid" }
  | { kind: "valid"; bbox: EgmsBbox };

function parseBboxInputs(
  west: string,
  south: string,
  east: string,
  north: string,
): ParsedBboxState {
  const parts = [west, south, east, north].map((s) => s.trim());
  if (parts.every((s) => s.length === 0)) {
    return { kind: "empty" };
  }
  if (parts.some((s) => s.length === 0)) {
    return { kind: "invalid" };
  }
  const vals = parts.map((s) => Number(s));
  if (vals.some((n) => !Number.isFinite(n))) {
    return { kind: "invalid" };
  }
  const [w, s, e, n] = vals;
  if (w < -180 || e > 180 || s < -90 || n > 90) {
    return { kind: "invalid" };
  }
  if (w >= e || s >= n) {
    return { kind: "invalid" };
  }
  return { kind: "valid", bbox: [w, s, e, n] };
}

function isArchivedRelease(release: EgmsRelease): boolean {
  return ARCHIVED_RELEASES.includes(release);
}

function bboxKey(bbox?: EgmsBbox | null): string {
  if (!bbox || bbox.length !== 4 || bbox.some((n) => !Number.isFinite(n))) return "";
  return `${bbox[0]},${bbox[1]},${bbox[2]},${bbox[3]}`;
}

/**
 * Workbench catalog panel for searching, downloading, and mapping European
 * Ground Motion Service (EGMS) burst (L2a/L2b) and 100 m Ortho grid (L3) tiles.
 */
export function EgmsCatalogPanel({
  mapWorkspaceId = "manual",
  downloadWorkspaceId = null,
  defaultBbox = null,
  aoiGeojson = null,
  store = unifiedMapLayerStore,
  className,
  onTileDownloaded,
  onAddToMap,
  onSwipeCompare,
  swipeEligible = false,
  resolveTileDataset,
}: EgmsCatalogPanelProps) {
  const { t } = useI18n();
  const [level, setLevel] = useState<EgmsLevel>("L3");
  const [orthoComponent, setOrthoComponent] = useState<EgmsOrthoComponent>("U");
  const [release, setRelease] = useState<EgmsRelease>("2020-2025");
  const [west, setWest] = useState(defaultBbox ? String(defaultBbox[0]) : "");
  const [south, setSouth] = useState(defaultBbox ? String(defaultBbox[1]) : "");
  const [east, setEast] = useState(defaultBbox ? String(defaultBbox[2]) : "");
  const [north, setNorth] = useState(defaultBbox ? String(defaultBbox[3]) : "");
  const [aoiDetached, setAoiDetached] = useState(false);
  const [includeMirror, setIncludeMirror] = useState(false);
  const [countryCode, setCountryCode] = useState("");

  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [response, setResponse] = useState<EgmsSearchTilesResponse | null>(null);

  const [downloadingKeys, setDownloadingKeys] = useState<Record<string, boolean>>({});
  const [downloadedPaths, setDownloadedPaths] = useState<Record<string, string>>({});
  const [downloadErrors, setDownloadErrors] = useState<Record<string, string>>({});

  const mountedRef = useRef(true);
  const searchSeqRef = useRef(0);
  const lastPropBboxKeyRef = useRef(bboxKey(defaultBbox));

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      searchSeqRef.current += 1;
    };
  }, []);

  // Keep editable bbox inputs synchronized whenever parent AOI bbox changes.
  const incomingBboxKey = bboxKey(defaultBbox);
  useEffect(() => {
    if (incomingBboxKey === lastPropBboxKeyRef.current) return;
    lastPropBboxKeyRef.current = incomingBboxKey;
    if (defaultBbox) {
      setWest(String(defaultBbox[0]));
      setSouth(String(defaultBbox[1]));
      setEast(String(defaultBbox[2]));
      setNorth(String(defaultBbox[3]));
    } else {
      setWest("");
      setSouth("");
      setEast("");
      setNorth("");
    }
  }, [defaultBbox, incomingBboxKey]);

  const aoiFingerprint = useMemo(() => {
    if (!aoiGeojson) return "";
    try {
      return JSON.stringify(aoiGeojson);
    } catch {
      return "geojson";
    }
  }, [aoiGeojson]);

  const lastAoiFingerprintRef = useRef(aoiFingerprint);
  useEffect(() => {
    if (aoiFingerprint === lastAoiFingerprintRef.current) return;
    lastAoiFingerprintRef.current = aoiFingerprint;
    setAoiDetached(false);
  }, [aoiFingerprint]);

  const effectiveAoiGeojson = aoiDetached ? null : aoiGeojson;
  const effectiveAoiFingerprint = aoiDetached ? "" : aoiFingerprint;

  const scopeKey = useMemo(
    () =>
      [
        mapWorkspaceId,
        downloadWorkspaceId ?? "",
        level,
        level === "L3" ? orthoComponent : "",
        release,
        west.trim(),
        south.trim(),
        east.trim(),
        north.trim(),
        includeMirror ? "mirror" : "official",
        includeMirror ? countryCode.trim().toUpperCase() : "",
        effectiveAoiFingerprint,
      ].join("|"),
    [
      countryCode,
      downloadWorkspaceId,
      east,
      effectiveAoiFingerprint,
      includeMirror,
      level,
      mapWorkspaceId,
      north,
      orthoComponent,
      release,
      south,
      west,
    ],
  );

  const activeScopeRef = useRef(scopeKey);
  activeScopeRef.current = scopeKey;

  const handleManualBboxChange = useCallback(
    (setter: React.Dispatch<React.SetStateAction<string>>, value: string) => {
      setter(value);
      if (aoiGeojson) {
        setAoiDetached(true);
      }
    },
    [aoiGeojson],
  );

  const handleResetToAoi = useCallback(() => {
    setAoiDetached(false);
    if (defaultBbox) {
      setWest(String(defaultBbox[0]));
      setSouth(String(defaultBbox[1]));
      setEast(String(defaultBbox[2]));
      setNorth(String(defaultBbox[3]));
    }
  }, [defaultBbox]);

  // Invalidate stale search results and bump sequence on any query scope change.
  const prevScopeRef = useRef(scopeKey);
  useEffect(() => {
    if (prevScopeRef.current === scopeKey) return;
    prevScopeRef.current = scopeKey;
    searchSeqRef.current += 1;
    setSearching(false);
    setResponse(null);
    setSearchError(null);
  }, [scopeKey]);

  const resolveErrorMessage = useCallback(
    (err: unknown): string => {
      const code = extractEgmsErrorCode(err);
      if (code && KNOWN_PANEL_ERROR_CODES.has(code)) {
        return t(`panels.egms.errors.${code}` as MessageKey);
      }
      return t("panels.egms.errors.EGMS_UPSTREAM_ERROR");
    },
    [t],
  );

  const archived = isArchivedRelease(release);

  const handleSearch = useCallback(async () => {
    setSearchError(null);
    const parsed = parseBboxInputs(west, south, east, north);
    if (parsed.kind === "invalid") {
      setSearchError(t("panels.egms.bboxInvalid"));
      return;
    }
    if (parsed.kind === "empty" && !effectiveAoiGeojson) {
      setSearchError(t("panels.egms.bboxRequired"));
      return;
    }

    const seq = ++searchSeqRef.current;
    // Clear stale results immediately on re-search.
    setResponse(null);
    setSearching(true);
    try {
      const cleanCc = countryCode.trim().toUpperCase();
      const res = await egmsSearchTiles({
        ...(parsed.kind === "valid" ? { bbox: parsed.bbox } : {}),
        ...(effectiveAoiGeojson ? { aoi_geojson: effectiveAoiGeojson } : {}),
        level,
        release,
        ...(level === "L3" ? { ortho_component: orthoComponent } : {}),
        include_community_preview: includeMirror,
        ...(includeMirror && cleanCc.length === 2 ? { community_country_code: cleanCc } : {}),
      });
      if (!mountedRef.current || seq !== searchSeqRef.current) return;
      setResponse(res);
    } catch (err) {
      if (!mountedRef.current || seq !== searchSeqRef.current) return;
      setSearchError(t("panels.egms.errorSearch", { error: resolveErrorMessage(err) }));
      setResponse(null);
    } finally {
      if (mountedRef.current && seq === searchSeqRef.current) {
        setSearching(false);
      }
    }
  }, [
    countryCode,
    east,
    effectiveAoiGeojson,
    includeMirror,
    level,
    north,
    orthoComponent,
    release,
    resolveErrorMessage,
    south,
    t,
    west,
  ]);

  const handleDownload = useCallback(
    async (tile: EgmsTileHit) => {
      const dlScopeKey = scopeKey;
      const dlKey = `${dlScopeKey}::${tile.id}`;
      const fallbackName = `${tile.id}.zip`;
      const filename = tile.filename?.trim() || fallbackName;
      const cleanDownloadWs = downloadWorkspaceId?.trim() || "";

      setDownloadingKeys((prev) => ({ ...prev, [dlKey]: true }));
      setDownloadErrors((prev) => {
        const next = { ...prev };
        delete next[dlKey];
        return next;
      });
      try {
        const request: EgmsDownloadTileRequest = {
          download_url: tile.download_url ?? null,
          filename,
          tile_id: tile.id,
          level: tile.level,
          release: tile.release,
          query_id: tile.query_id ?? null,
          ...(cleanDownloadWs ? { workspace_id: cleanDownloadWs } : {}),
        };
        const result = await egmsDownloadTile(request);
        if (!mountedRef.current || activeScopeRef.current !== dlScopeKey) return;
        setDownloadedPaths((prev) => ({ ...prev, [dlKey]: result.relative_path }));
        onTileDownloaded?.(result, tile);
      } catch (err) {
        if (!mountedRef.current || activeScopeRef.current !== dlScopeKey) return;
        setDownloadErrors((prev) => ({
          ...prev,
          [dlKey]: t("panels.egms.errorDownload", { error: resolveErrorMessage(err) }),
        }));
      } finally {
        if (mountedRef.current) {
          setDownloadingKeys((prev) => ({ ...prev, [dlKey]: false }));
        }
      }
    },
    [downloadWorkspaceId, onTileDownloaded, resolveErrorMessage, scopeKey, t],
  );

  const handleAddToMap = useCallback(
    (tile: EgmsTileHit) => {
      const dataset = resolveTileDataset?.(tile) ?? null;
      let addedLayer: UnifiedMapLayer | undefined;
      if (dataset) {
        addedLayer = upsertEgmsDeckLayer(store, mapWorkspaceId, dataset, {
          title: tile.filename ?? tile.id,
        });
      }
      onAddToMap?.(tile, addedLayer);
    },
    [mapWorkspaceId, onAddToMap, resolveTileDataset, store],
  );

  const levelLabel = (lvl: EgmsLevel): string => {
    if (lvl === "L2a") return t("panels.egms.levelL2a");
    if (lvl === "L2b") return t("panels.egms.levelL2b");
    return t("panels.egms.levelL3");
  };

  const hasOfficialTiles = Boolean(response && response.tiles.length > 0);
  const resultIsOfficial = response
    ? hasOfficialTiles || response.provenance !== COMMUNITY_MIRROR_PROVENANCE
    : !includeMirror;

  return (
    <section
      data-testid="egms-catalog-panel"
      data-egms-source-mode={includeMirror ? "community_preview" : "official"}
      className={cn(
        "flex min-w-0 flex-col gap-3 rounded-xl border border-sp-line bg-sp-surface p-4 text-sp-text",
        className,
      )}
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <Compass className="h-4 w-4 shrink-0 text-primary" aria-hidden="true" />
            <h2 className="text-sm font-semibold text-sp-text">{t("panels.egms.title")}</h2>
          </div>
          <p className="mt-0.5 text-xs text-sp-text-muted">{t("panels.egms.subtitle")}</p>
        </div>

        <Badge
          variant="outline"
          data-testid="egms-provenance-badge"
          className={cn(
            "shrink-0",
            includeMirror
              ? "border-transparent bg-sp-warning-bg text-sp-warning-text"
              : "border-sp-line bg-sp-surface-muted text-sp-text-secondary",
          )}
        >
          {includeMirror ? (
            <AlertTriangle className="h-3 w-3" aria-hidden="true" />
          ) : (
            <ShieldCheck className="h-3 w-3" aria-hidden="true" />
          )}
          <span>
            {includeMirror
              ? t("panels.egms.mirrorBadge")
              : t("panels.egms.officialBadge")}
          </span>
        </Badge>
      </div>

      {/* Product Level Selector */}
      <div className="space-y-1.5">
        <span className="block text-xs font-medium text-sp-text-secondary">
          {t("panels.egms.levelLabel")}
        </span>
        <div className="flex flex-wrap gap-1.5" role="group" aria-label={t("panels.egms.levelLabel")}>
          {EGMS_LEVELS.map((lvl) => (
            <Button
              key={lvl}
              type="button"
              size="sm"
              variant={level === lvl ? "default" : "outline"}
              data-testid={`egms-level-${lvl}`}
              aria-pressed={level === lvl}
              onClick={() => setLevel(lvl)}
            >
              {levelLabel(lvl)}
            </Button>
          ))}
        </div>
      </div>

      {/* L3 Ortho Component + Release */}
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        {level === "L3" && (
          <div className="space-y-1.5">
            <span className="block text-xs font-medium text-sp-text-secondary">
              {t("panels.egms.orthoComponentLabel")}
            </span>
            <div className="flex gap-1.5" role="group" aria-label={t("panels.egms.orthoComponentLabel")}>
              {(["U", "E"] as const).map((comp) => (
                <Button
                  key={comp}
                  type="button"
                  size="sm"
                  variant={orthoComponent === comp ? "default" : "outline"}
                  data-testid={`egms-ortho-${comp}`}
                  aria-pressed={orthoComponent === comp}
                  onClick={() => setOrthoComponent(comp)}
                >
                  {comp === "U" ? t("panels.egms.orthoU") : t("panels.egms.orthoE")}
                </Button>
              ))}
            </div>
          </div>
        )}

        <div className="space-y-1.5">
          <span
            id="egms-release-label"
            className="block text-xs font-medium text-sp-text-secondary"
          >
            {t("panels.egms.releaseLabel")}
          </span>
          <SpSelect
            data-testid="egms-release-select"
            aria-label={t("panels.egms.releaseLabel")}
            size="md"
            value={release}
            onChange={(next) => setRelease(next as EgmsRelease)}
            options={ALL_RELEASES.map((rel) => ({ value: rel, label: rel }))}
          />
        </div>
      </div>

      {archived && (
        <div
          role="note"
          data-testid="egms-archived-release-notice"
          className="flex items-start gap-2 rounded-lg border border-sp-line bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
        >
          <Info className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>{t("panels.egms.releaseArchivedNotice")}</span>
        </div>
      )}

      {/* AOI BBox Inputs */}
      <div className="space-y-1.5">
        <div className="flex flex-wrap items-center gap-2">
          <span className="flex items-center gap-1.5 text-xs font-medium text-sp-text-secondary">
            <MapPin className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{t("panels.egms.bboxLabel")}</span>
          </span>
          {effectiveAoiGeojson && (
            <Badge
              variant="neutral"
              data-testid="egms-aoi-polygon-badge"
              className="border-transparent bg-sp-success-bg text-sp-success-text"
            >
              {t("panels.egms.aoiPolygonActiveBadge")}
            </Badge>
          )}
          {aoiGeojson && aoiDetached && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              data-testid="egms-reset-aoi-btn"
              className="h-6 px-2 text-xs"
              onClick={handleResetToAoi}
            >
              {t("panels.egms.resetToAoiBtn")}
            </Button>
          )}
        </div>
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
          <Input
            aria-label={t("panels.egms.bboxWest")}
            data-testid="egms-bbox-west"
            value={west}
            onChange={(e) => handleManualBboxChange(setWest, e.target.value)}
            placeholder={t("panels.egms.bboxWest")}
            inputMode="decimal"
          />
          <Input
            aria-label={t("panels.egms.bboxSouth")}
            data-testid="egms-bbox-south"
            value={south}
            onChange={(e) => handleManualBboxChange(setSouth, e.target.value)}
            placeholder={t("panels.egms.bboxSouth")}
            inputMode="decimal"
          />
          <Input
            aria-label={t("panels.egms.bboxEast")}
            data-testid="egms-bbox-east"
            value={east}
            onChange={(e) => handleManualBboxChange(setEast, e.target.value)}
            placeholder={t("panels.egms.bboxEast")}
            inputMode="decimal"
          />
          <Input
            aria-label={t("panels.egms.bboxNorth")}
            data-testid="egms-bbox-north"
            value={north}
            onChange={(e) => handleManualBboxChange(setNorth, e.target.value)}
            placeholder={t("panels.egms.bboxNorth")}
            inputMode="decimal"
          />
        </div>
      </div>

      {/* Explicit Opt-in Community Preview Mirror Toggle */}
      <div
        className={cn(
          "space-y-2 rounded-lg border px-3 py-2.5 transition-colors",
          includeMirror
            ? "border-sp-line bg-sp-warning-bg"
            : "border-sp-line bg-muted/20",
        )}
      >
        <label className="flex cursor-pointer items-start gap-2.5">
          <Checkbox
            data-testid="egms-mirror-toggle"
            checked={includeMirror}
            onChange={(e) => setIncludeMirror(e.target.checked)}
            className="mt-0.5"
            boxClassName={includeMirror ? undefined : "ring-1 ring-sp-text-muted/70"}
          />
          <div className="min-w-0">
            <span className="block text-xs font-medium text-sp-text">
              {t("panels.egms.mirrorToggleLabel")}
            </span>
            <span className="mt-0.5 block text-xs text-sp-text-muted">
              {t("panels.egms.mirrorToggleDesc")}
            </span>
          </div>
        </label>

        {includeMirror && (
          <div className="max-w-[200px] pl-6">
            <label
              htmlFor="egms-country-code-input"
              className="mb-1 block text-xs font-medium text-sp-text-secondary"
            >
              {t("panels.egms.countryCodeLabel")}
            </label>
            <Input
              id="egms-country-code-input"
              data-testid="egms-country-code-input"
              value={countryCode}
              onChange={(e) => setCountryCode(e.target.value.slice(0, 2).toUpperCase())}
              placeholder="IT"
              maxLength={2}
              className="h-8 font-mono text-xs uppercase"
            />
          </div>
        )}
      </div>

      <div className="flex items-center gap-2">
        <Button
          type="button"
          size="sm"
          data-testid="egms-search-btn"
          loading={searching}
          loadingLabel={t("panels.egms.searchingBtn")}
          disabled={searching}
          onClick={() => void handleSearch()}
        >
          <Search className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{t("panels.egms.searchBtn")}</span>
        </Button>
      </div>

      {searchError && (
        <div
          role="alert"
          data-testid="egms-search-error"
          className="flex items-start gap-2 rounded-lg border border-sp-line bg-sp-danger-bg px-3 py-2 text-xs text-sp-danger-text"
        >
          <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>{searchError}</span>
        </div>
      )}

      {/* Search Results: Official API Tiles strictly separated from Community Mirror Hints */}
      {response && (
        <div className="space-y-3" data-testid="egms-search-results">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-sp-text-muted">
            <span>
              {t("panels.egms.tileCountSummary", {
                count: response.tile_count,
                filtered: response.filtered_out_count,
              })}
            </span>
            <Badge
              variant="outline"
              data-testid="egms-result-provenance"
              className={cn(
                resultIsOfficial
                  ? "border-sp-line bg-sp-surface-muted text-sp-text-secondary"
                  : "border-transparent bg-sp-warning-bg text-sp-warning-text",
              )}
            >
              {resultIsOfficial
                ? OFFICIAL_EGMS_PROVENANCE
                : COMMUNITY_MIRROR_PROVENANCE}
            </Badge>
          </div>

          {response.tiles.length === 0 ? (
            <p
              data-testid="egms-empty-state"
              className="rounded-lg border border-dashed border-sp-line px-3 py-4 text-center text-xs text-sp-text-muted"
            >
              {t("panels.egms.emptyState")}
            </p>
          ) : (
            <ul className="space-y-2" data-testid="egms-official-tile-list">
              {response.tiles.map((tile) => {
                const dlKey = `${scopeKey}::${tile.id}`;
                const isDownloading = Boolean(downloadingKeys[dlKey]);
                const savedRel = downloadedPaths[dlKey];
                const dlErr = downloadErrors[dlKey];
                const overlapPct = Number.isFinite(tile.overlap_ratio)
                  ? Math.round(tile.overlap_ratio * 100)
                  : 0;
                return (
                  <li
                    key={`${tile.id}-${tile.level}-${tile.release}`}
                    data-testid={`egms-tile-row-${tile.id}`}
                    className="space-y-2 rounded-lg border border-sp-line bg-background p-3"
                  >
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="truncate font-mono text-xs font-semibold text-sp-text">
                          {tile.filename || tile.id}
                        </div>
                        <div className="mt-1 flex flex-wrap gap-1.5">
                          <Badge variant="outline">{tile.level}</Badge>
                          <Badge variant="neutral">{tile.release}</Badge>
                          {tile.direction && <Badge variant="neutral">{tile.direction}</Badge>}
                          {tile.swath && <Badge variant="neutral">{tile.swath}</Badge>}
                          {tile.ortho_component && (
                            <Badge variant="default">{tile.ortho_component}</Badge>
                          )}
                          {typeof tile.relative_orbit === "number" && (
                            <Badge variant="neutral">
                              {t("panels.egms.trackLabel")} {tile.relative_orbit}
                            </Badge>
                          )}
                          <Badge
                            variant="neutral"
                            className="border-transparent bg-sp-success-bg text-sp-success-text"
                          >
                            {t("panels.egms.overlapLabel")} {overlapPct}%
                          </Badge>
                        </div>
                      </div>

                      <div className="flex flex-wrap items-center gap-1.5">
                        <Button
                          type="button"
                          size="sm"
                          data-testid={`egms-download-btn-${tile.id}`}
                          disabled={isDownloading}
                          onClick={() => void handleDownload(tile)}
                        >
                          {isDownloading ? (
                            <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                          ) : (
                            <Download className="h-3.5 w-3.5" aria-hidden="true" />
                          )}
                          <span>
                            {isDownloading
                              ? t("panels.egms.downloadingBtn")
                              : t("panels.egms.downloadBtn")}
                          </span>
                        </Button>

                        {(onAddToMap || resolveTileDataset) && (
                          <Button
                            type="button"
                            size="sm"
                            variant="outline"
                            data-testid={`egms-add-map-btn-${tile.id}`}
                            onClick={() => handleAddToMap(tile)}
                          >
                            <Layers className="h-3.5 w-3.5" aria-hidden="true" />
                            <span>{t("panels.egms.addToMapBtn")}</span>
                          </Button>
                        )}

                        {onSwipeCompare && (
                          <Button
                            type="button"
                            size="sm"
                            variant="outline"
                            data-testid={`egms-swipe-btn-${tile.id}`}
                            disabled={!swipeEligible}
                            title={
                              swipeEligible
                                ? undefined
                                : t("panels.egms.swipeUnavailableTooltip")
                            }
                            onClick={() => {
                              if (swipeEligible) {
                                onSwipeCompare(tile);
                              }
                            }}
                          >
                            <Columns2 className="h-3.5 w-3.5" aria-hidden="true" />
                            <span>{t("panels.egms.swipeCompareBtn")}</span>
                          </Button>
                        )}
                      </div>
                    </div>

                    {savedRel && (
                      <p
                        role="status"
                        data-testid={`egms-downloaded-notice-${tile.id}`}
                        className="flex items-center gap-1.5 rounded-md bg-sp-success-bg px-2.5 py-1.5 text-xs text-sp-success-text"
                      >
                        <ShieldCheck className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                        <span>{t("panels.egms.downloadedNotice", { path: savedRel })}</span>
                      </p>
                    )}

                    {dlErr && (
                      <p
                        role="alert"
                        data-testid={`egms-download-error-${tile.id}`}
                        className="flex items-center gap-1.5 rounded-md bg-sp-danger-bg px-2.5 py-1.5 text-xs text-sp-danger-text"
                      >
                        <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                        <span>{dlErr}</span>
                      </p>
                    )}
                  </li>
                );
              })}
            </ul>
          )}

          {response.community_preview_hints && response.community_preview_hints.length > 0 && (
            <div
              data-testid="egms-mirror-hints"
              className="space-y-1.5 rounded-lg border border-sp-line bg-sp-warning-bg p-3 text-xs text-sp-warning-text"
            >
              <div className="flex items-center gap-1.5 font-medium">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>{t("panels.egms.mirrorHintTitle")}</span>
              </div>
              <p className="text-sp-text-secondary">
                {t("panels.egms.mirrorHintSeparatorNote")}
              </p>
              {response.community_preview_hints.map((hint, idx) => (
                <div key={`${hint.provenance}-${idx}`} className="text-sp-text-secondary">
                  <span className="font-medium text-sp-warning-text">
                    {COMMUNITY_MIRROR_PROVENANCE}
                  </span>
                  {" - "}
                  <span>{hint.notice}</span>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {!response && !searching && !searchError && (
        <div
          data-testid="egms-idle-guidance"
          className="mt-1 flex items-center gap-2 rounded-lg border border-dashed border-sp-line bg-sp-surface-muted/40 px-3 py-3 text-xs text-sp-text-muted"
        >
          <Compass className="h-4 w-4 shrink-0 text-sp-text-muted" aria-hidden="true" />
          <span>{t("panels.egms.idleGuidance")}</span>
        </div>
      )}

      {/* Mandatory Copernicus CLMS Attribution Footer */}
      <footer
        data-testid="egms-attribution-footer"
        className="mt-auto border-t border-sp-line pt-2.5 text-[11px] leading-relaxed text-sp-text-muted"
      >
        <span className="font-medium text-sp-text-secondary">
          {t("panels.egms.attributionLabel")}:{" "}
        </span>
        <span>{response?.attribution || EGMS_ATTRIBUTION}</span>
      </footer>
    </section>
  );
}
