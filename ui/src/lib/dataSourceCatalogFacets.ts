/**
 * dataSourceCatalogFacets.ts
 * Scientific facet metadata, vertical datum badges, pinned sources persistence,
 * popular dataset quick-jump presets, and side-by-side comparison descriptors.
 */

import type { Locale } from "../i18n/types.ts";
import { getStorage } from "./webStorage.ts";
import { CATALOG_METADATA_REGISTRY, type CatalogItem } from "./dataSourceCatalogLogic.ts";

export type VerticalDatumKind = "all" | "egm2008" | "egm96" | "wgs84_ellipsoid";
export type SpatialResolutionTier = "all" | "sub_10m" | "10m_30m" | "30m_250m" | "coarse_or_vector";
export type CatalogLicenseTier = "all" | "open_free" | "open_account";
export type CatalogSensorFamily =
  | "all"
  | "sar"
  | "optical"
  | "dem_altimetry"
  | "atmospheric_climate"
  | "geodesy_vector";

export interface ScientificFacetFilters {
  verticalDatum: VerticalDatumKind;
  resolutionTier: SpatialResolutionTier;
  licenseTier: CatalogLicenseTier;
  sensorFamily: CatalogSensorFamily;
  pinnedOnly?: boolean;
}

export const DEFAULT_SCIENTIFIC_FACET_FILTERS: ScientificFacetFilters = {
  verticalDatum: "all",
  resolutionTier: "all",
  licenseTier: "all",
  sensorFamily: "all",
  pinnedOnly: false,
};

export interface SourceScientificProfile {
  verticalDatum: Exclude<VerticalDatumKind, "all"> | null;
  resolutionTier: Exclude<SpatialResolutionTier, "all">;
  resolutionLabel: { "zh-CN": string; en: string; ja: string };
  licenseLabel: { "zh-CN": string; en: string; ja: string };
  sensorFamily: Exclude<CatalogSensorFamily, "all">;
}

export const PINNED_CATALOG_SOURCES_STORAGE_KEY = "eostage.dataCatalog.pinnedSources.v1";
export const MAX_PINNED_SOURCES = 16;
export const MAX_COMPARE_SOURCES = 4;

export interface PopularCatalogChip {
  resourceId: string;
  label: { "zh-CN": string; en: string; ja: string };
}

export const POPULAR_CATALOG_CHIPS: readonly PopularCatalogChip[] = [
  {
    resourceId: "science.sentinel-1.standard.v1",
    label: { "zh-CN": "Sentinel-1", en: "Sentinel-1", ja: "Sentinel-1" },
  },
  {
    resourceId: "science.nisar.l.rslc.provisional.v1",
    label: { "zh-CN": "NISAR L", en: "NISAR L", ja: "NISAR L" },
  },
  {
    resourceId: "science.sentinel-2.l2a.v1",
    label: { "zh-CN": "Sentinel-2", en: "Sentinel-2", ja: "Sentinel-2" },
  },
  {
    resourceId: "dem.cop30.v1",
    label: { "zh-CN": "COP30 DEM", en: "COP30 DEM", ja: "COP30 DEM" },
  },
  {
    resourceId: "science.swot.l2-hr.hydrology.v1",
    label: { "zh-CN": "SWOT 水文", en: "SWOT Hydrology", ja: "SWOT 水文" },
  },
];

const VERTICAL_DATUM_OVERRIDES: Record<string, Exclude<VerticalDatumKind, "all">> = {
  "dem.nisar-dem.v1": "wgs84_ellipsoid",
  "dem.aw3d30-ellipsoidal.v1": "wgs84_ellipsoid",
  "dem.srtm-gl1-ellipsoidal.v1": "wgs84_ellipsoid",
  "dem.cop30.v1": "egm2008",
  "dem.cop90.v1": "egm2008",
  "dem.fabdem.v1": "egm2008",
  "science.gee.dem-glo30.v1": "egm2008",
  "science.swot.l2-hr.hydrology.v1": "egm2008",
  "science.noaa.etopo-2022.v1": "egm2008",
  "dem.aw3d30.v1": "egm96",
  "dem.srtm-gl1.v1": "egm96",
  "dem.srtm-gl3.v1": "egm96",
  "dem.nasadem.v1": "egm96",
  "dem.gem15-dtm.v1": "egm96",
  "dem.gem15-dsm.v1": "egm96",
  "dem.aster-gdem.v3": "egm96",
  "science.gee.nasadem.v1": "egm96",
  "science.gee.gem-15.v1": "egm96",
};

const RESOLUTION_OVERRIDES: Record<
  string,
  { tier: Exclude<SpatialResolutionTier, "all">; label: { "zh-CN": string; en: string; ja: string } }
> = {
  "science.sentinel-1.standard.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "5×20 m (IW)", en: "5×20 m (IW)", ja: "5×20 m (IW)" },
  },
  "science.sentinel-1.slc-burst.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "5×20 m (Burst)", en: "5×20 m (Burst)", ja: "5×20 m (Burst)" },
  },
  "science.nisar.l.rslc.provisional.v1": {
    tier: "sub_10m",
    label: { "zh-CN": "3–10 m (L 波段)", en: "3–10 m (L-band)", ja: "3–10 m (Lバンド)" },
  },
  "science.nisar.s.ssar.rslc.v1": {
    tier: "sub_10m",
    label: { "zh-CN": "3–10 m (S 波段)", en: "3–10 m (S-band)", ja: "3–10 m (Sバンド)" },
  },
  "science.sentinel-2.l2a.v1": {
    tier: "sub_10m",
    label: { "zh-CN": "10 / 20 / 60 m", en: "10 / 20 / 60 m", ja: "10 / 20 / 60 m" },
  },
  "science.sentinel-2.l1c.v1": {
    tier: "sub_10m",
    label: { "zh-CN": "10 / 20 / 60 m", en: "10 / 20 / 60 m", ja: "10 / 20 / 60 m" },
  },
  "science.opera.disp-s1.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "science.aws.sentinel-1-grd.v1": {
    tier: "sub_10m",
    label: { "zh-CN": "10 m", en: "10 m", ja: "10 m" },
  },
  "science.alos.palsar-mosaic.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "25 m", en: "25 m", ja: "25 m" },
  },
  "science.alos-2.palsar-2.scansar-l1.1.v1": {
    tier: "30m_250m",
    label: { "zh-CN": "50 m", en: "50 m", ja: "50 m" },
  },
  "science.isro.eos04.mrs-l2b.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "18 / 25 m", en: "18 / 25 m", ja: "18 / 25 m" },
  },
  "science.jrc.gsw.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "science.landsat.c2-l2.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "science.hls.l30.v2": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "science.hls.s30.v2": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "dem.cop30.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m (1″)", en: "30 m (1″)", ja: "30 m (1″)" },
  },
  "dem.cop90.v1": {
    tier: "30m_250m",
    label: { "zh-CN": "90 m (3″)", en: "90 m (3″)", ja: "90 m (3″)" },
  },
  "dem.nisar-dem.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "dem.aw3d30.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "dem.aw3d30-ellipsoidal.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "dem.srtm-gl1.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m (1″)", en: "30 m (1″)", ja: "30 m (1″)" },
  },
  "dem.srtm-gl1-ellipsoidal.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m (1″)", en: "30 m (1″)", ja: "30 m (1″)" },
  },
  "dem.srtm-gl3.v1": {
    tier: "30m_250m",
    label: { "zh-CN": "90 m (3″)", en: "90 m (3″)", ja: "90 m (3″)" },
  },
  "dem.nasadem.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "dem.fabdem.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "dem.gem15-dtm.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "15 m (0.5″)", en: "15 m (0.5″)", ja: "15 m (0.5″)" },
  },
  "dem.gem15-dsm.v1": {
    tier: "10m_30m",
    label: { "zh-CN": "15 m (0.5″)", en: "15 m (0.5″)", ja: "15 m (0.5″)" },
  },
  "dem.aster-gdem.v3": {
    tier: "10m_30m",
    label: { "zh-CN": "30 m", en: "30 m", ja: "30 m" },
  },
  "science.esa.worldcover.v1": {
    tier: "sub_10m",
    label: { "zh-CN": "10 m", en: "10 m", ja: "10 m" },
  },
  "science.isro.resourcesat.liss4.v1": {
    tier: "sub_10m",
    label: { "zh-CN": "5.8 m", en: "5.8 m", ja: "5.8 m" },
  },
  "science.swot.l2-hr.hydrology.v1": {
    tier: "30m_250m",
    label: { "zh-CN": "100 / 250 m · 矢量", en: "100 / 250 m · Vector", ja: "100 / 250 m・ベクタ" },
  },
  "science.modis.ndvi.v1": {
    tier: "30m_250m",
    label: { "zh-CN": "250 m", en: "250 m", ja: "250 m" },
  },
  "science.nasa.emit.l2a.v1": {
    tier: "30m_250m",
    label: { "zh-CN": "60 m", en: "60 m", ja: "60 m" },
  },
  "science.nasa.ecostress.l2t.v1": {
    tier: "30m_250m",
    label: { "zh-CN": "70 m", en: "70 m", ja: "70 m" },
  },
  "auxiliary.xyz-tiles.v1": {
    tier: "sub_10m",
    label: { "zh-CN": "亚米至百米 (Z1–Z20)", en: "Sub-meter to 100 m (Z1–Z20)", ja: "サブm〜100 m (Z1–Z20)" },
  },
};

export function inferVerticalDatum(item: CatalogItem): Exclude<VerticalDatumKind, "all"> | null {
  if (VERTICAL_DATUM_OVERRIDES[item.resourceId]) {
    return VERTICAL_DATUM_OVERRIDES[item.resourceId];
  }
  if (inferSensorFamily(item) !== "dem_altimetry") {
    return null;
  }
  const canonical = CATALOG_METADATA_REGISTRY[item.resourceId];
  const haystack = canonical
    ? `${canonical.name} ${canonical.subtitle} ${canonical.description}`.toLowerCase()
    : `${item.name} ${item.subtitle} ${item.description}`.toLowerCase();
  if (haystack.includes("egm2008") || haystack.includes("egm-2008")) return "egm2008";
  if (haystack.includes("egm96") || haystack.includes("egm-96")) return "egm96";
  if (haystack.includes("ellipsoid") || haystack.includes("椭球高") || haystack.includes("楕円体")) {
    return "wgs84_ellipsoid";
  }
  return null;
}

export function formatVerticalDatumBadge(
  datum: Exclude<VerticalDatumKind, "all">,
  locale: Locale,
): string {
  switch (datum) {
    case "wgs84_ellipsoid":
      if (locale === "en") return "WGS84 Ellipsoid";
      if (locale === "ja") return "WGS84 楕円体高";
      return "WGS84 椭球高";
    case "egm2008":
      return "EGM2008";
    case "egm96":
      return "EGM96";
  }
}

const OPTICAL_THEMATIC_RESOURCE_IDS: ReadonlySet<string> = new Set([
  "science.esa.worldcover.v1",
  "science.jrc.gsw.v1",
  "science.modis.ndvi.v1",
  "science.whu.clcd.v1",
  "science.nasa.ecostress.l2t.v1",
  "auxiliary.xyz-tiles.v1",
]);

export function inferSensorFamily(item: CatalogItem): Exclude<CatalogSensorFamily, "all"> {
  if (
    item.category === "primary-sar" ||
    item.bandTag === "C" ||
    item.bandTag === "L" ||
    item.bandTag === "S" ||
    item.bandTag === "X" ||
    item.resourceId === "science.isro.eos04.sm.v1"
  ) {
    return "sar";
  }
  if (
    item.category === "primary-optical" ||
    item.bandTag === "optical" ||
    OPTICAL_THEMATIC_RESOURCE_IDS.has(item.resourceId)
  ) {
    return "optical";
  }
  if (
    item.category === "primary-dem" ||
    item.bandTag === "dem" ||
    item.resourceId.startsWith("dem.") ||
    item.resourceId === "science.swot.l2-hr.hydrology.v1" ||
    item.resourceId === "science.tum.eot20.v1" ||
    item.resourceId.includes("bathymetry") ||
    item.resourceId.includes("etopo")
  ) {
    return "dem_altimetry";
  }
  if (
    item.category === "auxiliary-atmospheric" ||
    item.resourceId.startsWith("atmospheric.") ||
    item.resourceId.startsWith("ionospheric.") ||
    item.resourceId.includes("weather") ||
    item.resourceId.includes("era5") ||
    item.resourceId.includes("s5p")
  ) {
    return "atmospheric_climate";
  }
  return "geodesy_vector";
}

function inferResolution(
  item: CatalogItem,
): { tier: Exclude<SpatialResolutionTier, "all">; label: { "zh-CN": string; en: string; ja: string } } {
  if (RESOLUTION_OVERRIDES[item.resourceId]) {
    return RESOLUTION_OVERRIDES[item.resourceId];
  }
  const canonical = CATALOG_METADATA_REGISTRY[item.resourceId];
  const text = canonical ? `${canonical.name} ${canonical.subtitle}` : `${item.name} ${item.subtitle}`;
  const mMatch = text.match(/(\d+(?:\.\d+)?)\s*(?:m|米)(?!\w)/i);
  if (mMatch) {
    const val = Number.parseFloat(mMatch[1]);
    if (Number.isFinite(val)) {
      const labelStr = `${mMatch[1]} m`;
      const tier: Exclude<SpatialResolutionTier, "all"> =
        val <= 10 ? "sub_10m" : val <= 35 ? "10m_30m" : val <= 250 ? "30m_250m" : "coarse_or_vector";
      return {
        tier,
        label: { "zh-CN": labelStr, en: labelStr, ja: labelStr },
      };
    }
  }
  if (
    item.category === "auxiliary-orbit" ||
    item.category === "auxiliary-geodesy" ||
    item.resourceId.includes("overture")
  ) {
    return {
      tier: "coarse_or_vector",
      label: { "zh-CN": "矢量 / 轨道历书", en: "Vector / Ephemeris", ja: "ベクタ / 軌道暦" },
    };
  }
  return {
    tier: "coarse_or_vector",
    label: { "zh-CN": "多尺度 / 区域网格", en: "Multi-scale / Grid", ja: "マルチスケール / グリッド" },
  };
}

function inferLicenseLabel(item: CatalogItem): { "zh-CN": string; en: string; ja: string } {
  if (item.resourceId.includes("sentinel") || item.resourceId.includes("cop") || item.resourceId.includes("esa")) {
    return {
      "zh-CN": "Copernicus 开放许可",
      en: "Copernicus Open License",
      ja: "Copernicus オープンライセンス",
    };
  }
  if (item.resourceId.includes("nisar") || item.resourceId.includes("nasa") || item.resourceId.includes("opera") || item.resourceId.includes("swot") || item.resourceId.includes("aria") || item.resourceId.includes("hls") || item.resourceId.includes("modis")) {
    return {
      "zh-CN": "NASA 开放科研数据",
      en: "NASA Open Science Data",
      ja: "NASA オープンデータ",
    };
  }
  if (item.resourceId.includes("landsat") || item.resourceId.includes("usgs")) {
    return {
      "zh-CN": "USGS 公共领域开放",
      en: "USGS Public Domain",
      ja: "USGS パブリックドメイン",
    };
  }
  if (item.resourceId.includes("fabdem")) {
    return {
      "zh-CN": "CC BY-NC-SA 4.0",
      en: "CC BY-NC-SA 4.0",
      ja: "CC BY-NC-SA 4.0",
    };
  }
  if (item.accountRequirement === "free") {
    return {
      "zh-CN": "开放免费获取",
      en: "Open Free Access",
      ja: "オープン無料アクセス",
    };
  }
  return {
    "zh-CN": "科研注册开放许可",
    en: "Open Research (Account)",
    ja: "研究登録オープンライセンス",
  };
}

export function getSourceScientificProfile(item: CatalogItem): SourceScientificProfile {
  const res = inferResolution(item);
  return {
    verticalDatum: inferVerticalDatum(item),
    resolutionTier: res.tier,
    resolutionLabel: res.label,
    licenseLabel: inferLicenseLabel(item),
    sensorFamily: inferSensorFamily(item),
  };
}

export function countActiveScientificFacets(facets: ScientificFacetFilters): number {
  let count = 0;
  if (facets.verticalDatum !== "all") count += 1;
  if (facets.resolutionTier !== "all") count += 1;
  if (facets.licenseTier !== "all") count += 1;
  if (facets.sensorFamily !== "all") count += 1;
  return count;
}

export function filterByScientificFacets(
  items: CatalogItem[],
  facets: ScientificFacetFilters,
  pinnedIds: ReadonlySet<string>,
): CatalogItem[] {
  return items.filter((item) => {
    if (facets.pinnedOnly && !pinnedIds.has(item.resourceId)) {
      return false;
    }
    const profile = getSourceScientificProfile(item);
    if (facets.verticalDatum !== "all" && profile.verticalDatum !== facets.verticalDatum) {
      return false;
    }
    if (facets.resolutionTier !== "all" && profile.resolutionTier !== facets.resolutionTier) {
      return false;
    }
    if (facets.licenseTier !== "all") {
      if (facets.licenseTier === "open_free" && item.accountRequirement !== "free") return false;
      if (facets.licenseTier === "open_account" && item.accountRequirement !== "account_required") {
        return false;
      }
    }
    if (facets.sensorFamily !== "all" && profile.sensorFamily !== facets.sensorFamily) {
      return false;
    }
    return true;
  });
}

export function sortCatalogItemsWithPinned(
  items: CatalogItem[],
  pinnedIds: readonly string[],
): CatalogItem[] {
  if (pinnedIds.length === 0) return items;
  const rank = new Map<string, number>();
  pinnedIds.forEach((id, idx) => rank.set(id, idx));
  const pinned: CatalogItem[] = [];
  const rest: CatalogItem[] = [];
  for (const item of items) {
    if (rank.has(item.resourceId)) pinned.push(item);
    else rest.push(item);
  }
  pinned.sort((a, b) => (rank.get(a.resourceId) ?? 0) - (rank.get(b.resourceId) ?? 0));
  return [...pinned, ...rest];
}

export function getPinnedSourceIds(): string[] {
  try {
    const storage = getStorage();
    if (!storage) return [];
    const raw = storage.getItem(PINNED_CATALOG_SOURCES_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const entry of parsed) {
      if (typeof entry !== "string") continue;
      const trimmed = entry.trim();
      if (!trimmed || seen.has(trimmed)) continue;
      seen.add(trimmed);
      out.push(trimmed);
      if (out.length >= MAX_PINNED_SOURCES) break;
    }
    return out;
  } catch {
    return [];
  }
}

export function togglePinnedSourceId(resourceId: string): string[] {
  const trimmed = resourceId.trim();
  if (!trimmed) return getPinnedSourceIds();
  const current = getPinnedSourceIds();
  const exists = current.includes(trimmed);
  const next = exists
    ? current.filter((id) => id !== trimmed)
    : [trimmed, ...current].slice(0, MAX_PINNED_SOURCES);
  try {
    const storage = getStorage();
    storage?.setItem(PINNED_CATALOG_SOURCES_STORAGE_KEY, JSON.stringify(next));
  } catch {
    // ignore storage errors
  }
  return next;
}

export function clearPinnedSources(): void {
  try {
    const storage = getStorage();
    storage?.removeItem(PINNED_CATALOG_SOURCES_STORAGE_KEY);
  } catch {
    // ignore storage errors
  }
}

export function toggleCompareCandidateId(
  current: readonly string[],
  resourceId: string,
): string[] {
  const trimmed = resourceId.trim();
  if (!trimmed) return [...current];
  if (current.includes(trimmed)) {
    return current.filter((id) => id !== trimmed);
  }
  if (current.length >= MAX_COMPARE_SOURCES) {
    return [...current];
  }
  return [...current, trimmed];
}
