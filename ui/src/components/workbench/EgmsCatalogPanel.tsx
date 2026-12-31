import React, { useCallback, useState } from "react";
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
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import {
  COMMUNITY_MIRROR_PROVENANCE,
  EGMS_ATTRIBUTION,
  OFFICIAL_EGMS_PROVENANCE,
  egmsDownloadTile,
  egmsSearchTiles,
  formatEgmsIpcError,
  type EgmsBbox,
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

export interface EgmsCatalogPanelProps {
  workspaceId?: MapWorkspaceId;
  defaultBbox?: EgmsBbox;
  store?: UnifiedMapLayerStore;
  className?: string;
  onTileDownloaded?: (result: EgmsDownloadTileResult, tile: EgmsTileHit) => void;
  onAddToMap?: (tile: EgmsTileHit, layer?: UnifiedMapLayer) => void;
  onSwipeCompare?: (tile: EgmsTileHit) => void;
  /** Optional parser hook producing point/grid samples to add directly to `unifiedMapLayerStore`. */
  resolveTileDataset?: (tile: EgmsTileHit) => EgmsDatasetPayload | null;
}

function parseBboxInputs(
  west: string,
  south: string,
  east: string,
  north: string,
): EgmsBbox | null {
  const vals = [west, south, east, north].map((s) => Number(s.trim()));
  if (vals.some((n) => !Number.isFinite(n))) return null;
  const [w, s, e, n] = vals;
  if (w < -180 || e > 180 || s < -90 || n > 90) return null;
  if (w >= e || s >= n) return null;
  return [w, s, e, n];
}

function isArchivedRelease(release: EgmsRelease): boolean {
  return ARCHIVED_RELEASES.includes(release);
}

/**
 * Workbench catalog panel for searching, downloading, and mapping European
 * Ground Motion Service (EGMS) burst (L2a/L2b) and 100 m Ortho grid (L3) tiles.
 */
export function EgmsCatalogPanel({
  workspaceId = "manual",
  defaultBbox = [11.0, 43.0, 11.5, 43.5],
  store = unifiedMapLayerStore,
  className,
  onTileDownloaded,
  onAddToMap,
  onSwipeCompare,
  resolveTileDataset,
}: EgmsCatalogPanelProps) {
  const { t } = useI18n();
  const [level, setLevel] = useState<EgmsLevel>("L3");
  const [orthoComponent, setOrthoComponent] = useState<EgmsOrthoComponent>("U");
  const [release, setRelease] = useState<EgmsRelease>("2020-2025");
  const [west, setWest] = useState(String(defaultBbox[0]));
  const [south, setSouth] = useState(String(defaultBbox[1]));
  const [east, setEast] = useState(String(defaultBbox[2]));
  const [north, setNorth] = useState(String(defaultBbox[3]));
  const [includeMirror, setIncludeMirror] = useState(false);
  const [countryCode, setCountryCode] = useState("");

  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [response, setResponse] = useState<EgmsSearchTilesResponse | null>(null);

  const [downloadingIds, setDownloadingIds] = useState<Record<string, boolean>>({});
  const [downloadedPaths, setDownloadedPaths] = useState<Record<string, string>>({});
  const [downloadErrors, setDownloadErrors] = useState<Record<string, string>>({});

  const archived = isArchivedRelease(release);

  const handleSearch = useCallback(async () => {
    setSearchError(null);
    const bbox = parseBboxInputs(west, south, east, north);
    if (!bbox) {
      setSearchError(t("panels.egms.bboxInvalid"));
      return;
    }

    setSearching(true);
    try {
      const cleanCc = countryCode.trim().toUpperCase();
      const res = await egmsSearchTiles({
        bbox,
        level,
        release,
        ...(level === "L3" ? { ortho_component: orthoComponent } : {}),
        include_community_preview: includeMirror,
        ...(includeMirror && cleanCc.length === 2 ? { community_country_code: cleanCc } : {}),
      });
      setResponse(res);
    } catch (err) {
      const code = formatEgmsIpcError(err, "EGMS_UPSTREAM_ERROR");
      const detail =
        code === "EGMS_CREDENTIAL_REQUIRED"
          ? t("panels.egms.credentialRequiredHint")
          : code;
      setSearchError(t("panels.egms.errorSearch", { error: detail }));
      setResponse(null);
    } finally {
      setSearching(false);
    }
  }, [countryCode, east, includeMirror, level, north, orthoComponent, release, south, t, west]);

  const handleDownload = useCallback(
    async (tile: EgmsTileHit) => {
      const fallbackName = `${tile.id}.zip`;
      const filename = tile.filename?.trim() || fallbackName;
      setDownloadingIds((prev) => ({ ...prev, [tile.id]: true }));
      setDownloadErrors((prev) => {
        const next = { ...prev };
        delete next[tile.id];
        return next;
      });
      try {
        const result = await egmsDownloadTile({
          download_url: tile.download_url ?? null,
          filename,
          workspace_id: workspaceId,
          tile_id: tile.id,
          level: tile.level,
          release: tile.release,
          query_id: tile.query_id ?? null,
        });
        setDownloadedPaths((prev) => ({ ...prev, [tile.id]: result.relative_path }));
        onTileDownloaded?.(result, tile);
      } catch (err) {
        const code = formatEgmsIpcError(err, "EGMS_UPSTREAM_ERROR");
        setDownloadErrors((prev) => ({
          ...prev,
          [tile.id]: t("panels.egms.errorDownload", { error: code }),
        }));
      } finally {
        setDownloadingIds((prev) => ({ ...prev, [tile.id]: false }));
      }
    },
    [onTileDownloaded, t, workspaceId],
  );

  const handleAddToMap = useCallback(
    (tile: EgmsTileHit) => {
      const dataset = resolveTileDataset?.(tile) ?? null;
      let addedLayer: UnifiedMapLayer | undefined;
      if (dataset) {
        addedLayer = upsertEgmsDeckLayer(store, workspaceId, dataset, {
          title: tile.filename ?? tile.id,
        });
      }
      onAddToMap?.(tile, addedLayer);
    },
    [onAddToMap, resolveTileDataset, store, workspaceId],
  );

  const levelLabel = (lvl: EgmsLevel): string => {
    if (lvl === "L2a") return t("panels.egms.levelL2a");
    if (lvl === "L2b") return t("panels.egms.levelL2b");
    return t("panels.egms.levelL3");
  };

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
          variant={includeMirror ? "warning" : "default"}
          data-testid="egms-provenance-badge"
          className="shrink-0"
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
          <label
            htmlFor="egms-release-select"
            className="block text-xs font-medium text-sp-text-secondary"
          >
            {t("panels.egms.releaseLabel")}
          </label>
          <select
            id="egms-release-select"
            data-testid="egms-release-select"
            value={release}
            onChange={(e) => setRelease(e.target.value as EgmsRelease)}
            className="flex h-9 w-full rounded-sp-md border border-sp-line bg-sp-surface px-2.5 text-sm text-sp-text focus-visible:border-sp-accent focus-visible:outline-none"
          >
            {ALL_RELEASES.map((rel) => (
              <option key={rel} value={rel}>
                {rel}
              </option>
            ))}
          </select>
        </div>
      </div>

      {archived && (
        <div
          role="note"
          data-testid="egms-archived-release-notice"
          className="flex items-start gap-2 rounded-lg border border-warning/40 bg-warning/10 px-3 py-2 text-xs text-warning"
        >
          <Info className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>{t("panels.egms.releaseArchivedNotice")}</span>
        </div>
      )}

      {/* AOI BBox Inputs */}
      <div className="space-y-1.5">
        <span className="flex items-center gap-1.5 text-xs font-medium text-sp-text-secondary">
          <MapPin className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{t("panels.egms.bboxLabel")}</span>
        </span>
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
          <Input
            aria-label={t("panels.egms.bboxWest")}
            data-testid="egms-bbox-west"
            value={west}
            onChange={(e) => setWest(e.target.value)}
            placeholder={t("panels.egms.bboxWest")}
            inputMode="decimal"
          />
          <Input
            aria-label={t("panels.egms.bboxSouth")}
            data-testid="egms-bbox-south"
            value={south}
            onChange={(e) => setSouth(e.target.value)}
            placeholder={t("panels.egms.bboxSouth")}
            inputMode="decimal"
          />
          <Input
            aria-label={t("panels.egms.bboxEast")}
            data-testid="egms-bbox-east"
            value={east}
            onChange={(e) => setEast(e.target.value)}
            placeholder={t("panels.egms.bboxEast")}
            inputMode="decimal"
          />
          <Input
            aria-label={t("panels.egms.bboxNorth")}
            data-testid="egms-bbox-north"
            value={north}
            onChange={(e) => setNorth(e.target.value)}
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
            ? "border-warning/50 bg-warning/10"
            : "border-sp-line bg-muted/20",
        )}
      >
        <label className="flex cursor-pointer items-start gap-2.5">
          <Checkbox
            data-testid="egms-mirror-toggle"
            checked={includeMirror}
            onChange={(e) => setIncludeMirror(e.target.checked)}
            className="mt-0.5"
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
          className="flex items-start gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive"
        >
          <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>{searchError}</span>
        </div>
      )}

      {/* Search Results */}
      {response && (
        <div className="space-y-2.5" data-testid="egms-search-results">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-sp-text-muted">
            <span>
              {t("panels.egms.tileCountSummary", {
                count: response.tile_count,
                filtered: response.filtered_out_count,
              })}
            </span>
            <Badge
              variant={
                response.provenance === COMMUNITY_MIRROR_PROVENANCE ? "warning" : "default"
              }
              data-testid="egms-result-provenance"
            >
              {response.provenance || OFFICIAL_EGMS_PROVENANCE}
            </Badge>
          </div>

          {response.community_preview_hints && response.community_preview_hints.length > 0 && (
            <div
              data-testid="egms-mirror-hints"
              className="space-y-1.5 rounded-lg border border-warning/40 bg-warning/10 p-3 text-xs"
            >
              <div className="flex items-center gap-1.5 font-medium text-warning">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>{t("panels.egms.mirrorHintTitle")}</span>
              </div>
              {response.community_preview_hints.map((hint, idx) => (
                <div key={`${hint.provenance}-${idx}`} className="text-sp-text-secondary">
                  <span className="font-medium">{hint.provenance}</span>
                  {" - "}
                  <span>{hint.notice}</span>
                </div>
              ))}
            </div>
          )}

          {response.tiles.length === 0 ? (
            <p
              data-testid="egms-empty-state"
              className="rounded-lg border border-dashed border-sp-line px-3 py-4 text-center text-xs text-sp-text-muted"
            >
              {t("panels.egms.emptyState")}
            </p>
          ) : (
            <ul className="space-y-2">
              {response.tiles.map((tile) => {
                const isDownloading = Boolean(downloadingIds[tile.id]);
                const savedRel = downloadedPaths[tile.id];
                const dlErr = downloadErrors[tile.id];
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
                          <Badge variant="success">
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
                            onClick={() => onSwipeCompare(tile)}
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
                        className="flex items-center gap-1.5 text-xs text-success"
                      >
                        <ShieldCheck className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                        <span>{t("panels.egms.downloadedNotice", { path: savedRel })}</span>
                      </p>
                    )}

                    {dlErr && (
                      <p
                        role="alert"
                        data-testid={`egms-download-error-${tile.id}`}
                        className="flex items-center gap-1.5 text-xs text-destructive"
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
        </div>
      )}

      {/* Mandatory Copernicus CLMS Attribution Footer */}
      <footer
        data-testid="egms-attribution-footer"
        className="border-t border-sp-line pt-2.5 text-[11px] leading-relaxed text-sp-text-muted"
      >
        <span className="font-medium text-sp-text-secondary">
          {t("panels.egms.attributionLabel")}:{" "}
        </span>
        <span>{response?.attribution || EGMS_ATTRIBUTION}</span>
      </footer>
    </section>
  );
}
