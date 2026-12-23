/**
 * 结果列表能力契约（单一真源）：
 * 按数据源领域与真实返回行元数据，自适应推导同幅归组开关、可用排序键、默认排序与表内快速筛选胶囊。
 */

import { t } from "../../i18n/index.ts";
import type { SceneRow } from "../../lib/bridge.ts";
import { stackKey, trackKey } from "./mapLinkLogic.ts";
import { extractSceneMagnitude, type SortKey, type SortState } from "./resultListLogic.ts";
import { extractCloudCover } from "./rowProjection.ts";

export type ResultListDomain =
  | "sar_orbital"
  | "optical_tiled"
  | "optical_swath"
  | "keyhole_archive"
  | "wayback_archive"
  | "earthquake"
  | "geodesy"
  | "dem"
  | "orbit"
  | "atmospheric"
  | "static_thematic"
  | "gee";

export type ResultQuickFilterId =
  | "all"
  | "orbit:asc"
  | "orbit:desc"
  | "cloud:lte10"
  | "cloud:lte30"
  | "declass:free"
  | "declass:paid"
  | "wayback:changed"
  | "mag:gte5"
  | "mag:gte6";

export interface ResultQuickFilterOption {
  id: Exclude<ResultQuickFilterId, "all">;
  label: string;
  count: number;
}

export interface ResultListCapabilities {
  domain: ResultListDomain;
  supportsStackGrouping: boolean;
  supportsTrackGrouping: boolean;
  defaultSort: SortState;
  sortKeys: Array<{ key: SortKey; label: string }>;
  quickFilters: ResultQuickFilterOption[];
}

export function defaultSortForDomain(domain: ResultListDomain): SortState {
  return domain === "keyhole_archive"
    ? { key: "date", dir: "asc" }
    : { key: "date", dir: "desc" };
}

const OPTICAL_TILED_IDS = new Set<string>([
  "science.sentinel-2.l2a.v1",
  "science.sentinel-2.l1c.v1",
  "science.landsat.c2-l2.v1",
  "science.hls.l30.v2",
  "science.hls.s30.v2",
  // Legacy / projected aliases
  "science.hls.l30.v1",
  "science.hls.s30.v1",
  "optical.copernicus.s2.sr.v1",
  "optical.copernicus.s2.l2a.v1",
  "optical.copernicus.s2.l1c.v1",
  "hls_l30",
  "hls_s30",
  "sentinel-2 l2a",
  "sentinel-2 l1c",
  "landsat 8-9 c2 l2",
  "landsat c2 l2",
  "hls l30",
  "hls s30",
]);

const OPTICAL_SWATH_IDS = new Set<string>([
  "science.sentinel-3.standard.v1",
  "science.modis.ndvi.v1",
  "science.nasa.emit.l2a.v1",
  "science.dlr.enmap.l2a.v1",
  "science.nasa.ecostress.l2t.v1",
  "science.nasa.black-marble.v1",
  "science.isro.resourcesat.liss4.v1",
  "science.isro.irs1a.liss.v1",
  // Legacy / short aliases
  "optical.sentinel-3.standard",
  "optical.sentinel-3.standard.v1",
  "modis_ndvi",
  "nasa_emit",
  "dlr_enmap",
  "nasa_ecostress",
  "nasa_black_marble",
  "bhoonidhi_resourcesat_liss4",
  "bhoonidhi_irs1a_liss",
]);

const STATIC_THEMATIC_IDS = new Set<string>([
  "science.esa.worldcover.v1",
  "science.jrc.gsw.v1",
  "science.alos.palsar-mosaic.v1",
  "science.whu.clcd.v1",
  "science.tum.eot20.v1",
  "science.overture.maps.v1",
  "auxiliary.xyz-tiles.v1",
  "science.isro.eos04.sm.v1",
  // Legacy / short aliases
  "esa_worldcover",
  "jrc_gsw",
  "alos_palsar_mosaic",
  "whu_clcd",
  "tum_eot20",
  "overture_maps",
  "xyz-tiles",
  "bhoonidhi_eos04_sm",
]);

const SAR_ORBITAL_IDS = new Set<string>([
  "science.sentinel-1.standard.v1",
  "science.sentinel-1.slc-burst.v1",
  "science.opera.disp-s1.v1",
  "science.comet.licsar.v1",
  "science.nisar.l.rslc.provisional.v1",
  "science.nisar.s.ssar.rslc.v1",
  "science.alos-2.palsar-2.scansar-l1.1.v1",
  "science.alos.palsar.v1",
  "science.seasat.sar.v1",
  "science.aria.s1-gunw.v1",
  "science.aws.sentinel-1-grd.v1",
  "science.isro.eos04.mrs-l2b.v1",
  "science.opera.rtc-s1.v1",
  "science.mpc.sentinel-1-rtc.v1",
  // SWOT KaRIn hydrology products carry projected pass numbers and are
  // sorted by orbit pass like the SAR orbital domain.
  "science.swot.l2-hr.hydrology.v1",
  // Legacy / projected aliases
  "bhoonidhi_eos04_mrs_l2b",
  "opera_rtc_s1",
  "mpc_s1_rtc",
  "swot_l2_hydrology",
  "science.nisar.l.rslc.validated.v1",
  "science.nisar.s.rslc.provisional.v1",
  "science.nisar.l.v1",
  "science.nisar.s.v1",
  "sentinel-1",
  "slc-burst",
  "slc",
  "grd",
  "nisar",
  "alos-2",
  "alos palsar",
  "seasat",
  "opera",
  "s1-gunw",
]);

/**
 * 后端条目投影不含任何离散同幅空间键（无 Frame / Burst / 图幅号）的数据集：
 * 打开「同幅归组」只会逐景堆出未确认分组，属于误导开关。
 * 后端实际投影出真实空间键时（防御性）仍允许归组。
 */
const NO_SPATIAL_STACK_KEY_RESOURCE_IDS = new Set<string>([
  "science.aria.s1-gunw.v1",
  "aria_s1_gunw",
  "science.aws.sentinel-1-grd.v1",
  "aws_sentinel1_grd",
  "science.mpc.sentinel-1-rtc.v1",
  "mpc_s1_rtc",
  "science.isro.eos04.mrs-l2b.v1",
  "bhoonidhi_eos04_mrs_l2b",
  "science.swot.l2-hr.hydrology.v1",
  "swot_l2_hydrology",
]);

/**
 * 尝试仅凭规范或历史别名标识识别结果域（不做 family 默认猜测）。
 * 用于防止旧版/简化 resourceId 在 `activeSourceFamily` 回退为 `"sar"` 时泄漏 SAR 控件，
 * 以及在混源栈开关判断中准确拦截 Ecostress/地震/DEM/KeyHole。
 */
export function tryResolveKnownResultListDomain(
  resourceId: string | null | undefined,
  scientificMode?: string | null,
): ResultListDomain | null {
  const id = (resourceId ?? "").trim();
  const lower = id.toLowerCase();
  const mode = (scientificMode ?? "").trim().toLowerCase();

  if (mode === "gee" || lower.startsWith("science.gee.") || lower === "gee_catalog") {
    return "gee";
  }
  if (
    lower === "science.usgs.declass.v1" ||
    lower === "usgs_declass" ||
    lower.startsWith("usgs_declass") ||
    lower === "corona2" ||
    lower === "declassii" ||
    lower === "declassiii"
  ) {
    return "keyhole_archive";
  }
  if (lower === "event.usgs.earthquake.v1" || lower === "usgs_earthquake" || lower === "earthquake") {
    return "earthquake";
  }
  if (
    lower === "geodesy.ngl.gnss.v1" ||
    lower.startsWith("geodesy.") ||
    lower === "ngl_gnss" ||
    lower === "gem_active_faults"
  ) {
    return "geodesy";
  }
  if (
    mode === "dem" ||
    lower.startsWith("dem.") ||
    lower.startsWith("elevation.") ||
    lower === "science.gebco.bathymetry-2026.v1" ||
    lower === "science.noaa.etopo-2022.v1" ||
    lower === "gebco_2026" ||
    lower === "noaa_etopo_2022"
  ) {
    return "dem";
  }
  if (lower.startsWith("orbit.") || lower === "nisar_orbit_oe" || lower === "copernicus_pod_orbit") {
    return "orbit";
  }
  if (
    lower.startsWith("atmospheric.") ||
    lower.startsWith("ionospheric.") ||
    lower === "science.noaa.aws-weather.v1" ||
    lower === "open_meteo_era5" ||
    lower === "ionospheric_ionex" ||
    lower === "sentinel_5p" ||
    lower === "aws_weather" ||
    lower === "auxiliary.gacos.ztd.v1"
  ) {
    return "atmospheric";
  }
  if (OPTICAL_TILED_IDS.has(lower)) {
    return "optical_tiled";
  }
  if (OPTICAL_SWATH_IDS.has(lower) || lower.startsWith("science.sentinel-3.") || lower.startsWith("optical.sentinel-3.")) {
    return "optical_swath";
  }
  if (STATIC_THEMATIC_IDS.has(lower)) {
    return "static_thematic";
  }
  if (
    SAR_ORBITAL_IDS.has(lower) ||
    lower.startsWith("sar.") ||
    lower.startsWith("isro.nrsc.bhoonidhi.nisar.")
  ) {
    return "sar_orbital";
  }
  if (lower.includes("sentinel-2") || lower.includes("sentinel_2") || lower.includes("landsat") || lower.startsWith("hls")) {
    return "optical_tiled";
  }
  if (lower.includes("sentinel-1") || lower.includes("sentinel_1") || lower.includes("nisar") || lower.includes("palsar")) {
    return "sar_orbital";
  }
  return null;
}

export function resolveResultListDomain(
  resourceId: string | null | undefined,
  sourceFamily?: string | null,
  scientificMode?: string | null,
): ResultListDomain {
  const known = tryResolveKnownResultListDomain(resourceId, scientificMode);
  if (known) return known;

  const family = (sourceFamily ?? "").trim().toLowerCase();
  if (family === "dem") return "dem";
  if (family === "optical") return "optical_tiled";
  if (family === "sar") return "sar_orbital";
  return "static_thematic";
}

export function hasPositiveRemoteSize(scene: SceneRow): boolean {
  return (
    typeof scene.file_size_remote === "number" &&
    Number.isFinite(scene.file_size_remote) &&
    scene.file_size_remote > 0
  );
}

export function hasAcquisitionDate(scene: SceneRow): boolean {
  return (
    typeof scene.acquisition_datetime === "string" &&
    scene.acquisition_datetime.trim().length > 0
  );
}

export function normalizeOrbitDirection(scene: SceneRow): "asc" | "desc" | null {
  if (typeof scene.orbit_direction !== "string") return null;
  const raw = scene.orbit_direction.trim().toLowerCase();
  if (!raw) return null;
  if (raw.startsWith("asc")) return "asc";
  if (raw.startsWith("desc")) return "desc";
  return null;
}

export function extractDeclassDownloadable(scene: SceneRow): boolean | null {
  const meta = scene.native_metadata;
  if (!meta || typeof meta !== "object" || Array.isArray(meta)) return null;
  const val = (meta as Record<string, unknown>).downloadable;
  return typeof val === "boolean" ? val : null;
}

export function extractWaybackHasLocalChange(scene: SceneRow): boolean {
  const meta = scene.native_metadata;
  if (!meta || typeof meta !== "object" || Array.isArray(meta)) return false;
  return (meta as Record<string, unknown>).has_local_change === true;
}

export function isWaybackSceneRow(scene: SceneRow): boolean {
  if (scene.scene_id.startsWith("wayback::")) return true;
  const meta = scene.native_metadata;
  if (!meta || typeof meta !== "object" || Array.isArray(meta)) return false;
  return typeof (meta as Record<string, unknown>).wayback_release_num === "string";
}

export function isSceneStackable(
  scene: SceneRow,
  authoritativeResourceId?: string | null,
): boolean {
  const authKnown = authoritativeResourceId
    ? tryResolveKnownResultListDomain(authoritativeResourceId)
    : null;
  if (authKnown !== null) {
    return authKnown === "sar_orbital" || authKnown === "optical_tiled";
  }

  const ds = (scene.dataset ?? "").trim();
  if (ds) {
    const dsKnown = tryResolveKnownResultListDomain(ds);
    if (dsKnown !== null) {
      return dsKnown === "sar_orbital" || dsKnown === "optical_tiled";
    }
  }

  const hasOrbitNum =
    (typeof scene.relative_orbit === "number" && Number.isFinite(scene.relative_orbit)) ||
    (typeof scene.path === "number" && Number.isFinite(scene.path));
  if (
    hasOrbitNum &&
    typeof scene.frame === "number" &&
    Number.isFinite(scene.frame)
  ) {
    return true;
  }

  const key = stackKey(scene);
  if (!key) return false;
  return (
    key.startsWith("SAR:") ||
    key.startsWith("ASC:") ||
    key.startsWith("DESC:") ||
    key.startsWith("MGRS:") ||
    key.startsWith("WRS:") ||
    /^\d+:/.test(key)
  );
}

/**
 * 推导多源混合结果列表（如 Agent 「全部」视图）的同幅 / 同轨分组能力。
 * 与单源 `resolveResultListCapabilities` 保持一致的领域与空间键边界：
 * - 无空间键数据集（如 S1 GRD / RTC / ARIA GUNW）在缺少真实 `stackKey` 时不开启分组；
 * - SAR 支持同幅与同轨；光学瓦片仅在存在真实 `trackKey` 时开启同轨。
 */
export function resolveMixedGroupingCapabilities(
  scenes: readonly SceneRow[],
  resolveResourceIdForScene?: (scene: SceneRow) => string | null | undefined,
): { supportsStackGrouping: boolean; supportsTrackGrouping: boolean } {
  if (scenes.length === 0) {
    return { supportsStackGrouping: true, supportsTrackGrouping: true };
  }
  let supportsStackGrouping = false;
  let supportsTrackGrouping = false;
  for (const scene of scenes) {
    const rid = resolveResourceIdForScene?.(scene) ?? null;
    const normalizedRid = (rid ?? "").trim().toLowerCase();
    const hasSpatialKey = stackKey(scene) !== null;
    if (NO_SPATIAL_STACK_KEY_RESOURCE_IDS.has(normalizedRid) && !hasSpatialKey) {
      continue;
    }
    if (!isSceneStackable(scene, rid)) continue;
    supportsStackGrouping = true;
    const knownDomain =
      (rid ? tryResolveKnownResultListDomain(rid) : null) ??
      (scene.dataset ? tryResolveKnownResultListDomain(scene.dataset) : null);
    if (knownDomain === "sar_orbital" || trackKey(scene) !== null) {
      supportsTrackGrouping = true;
    }
    if (supportsStackGrouping && supportsTrackGrouping) break;
  }
  return { supportsStackGrouping, supportsTrackGrouping };
}

/**
 * 若当前 sortState.key 已被数据源或当前结果集裁剪掉，立即归一为当前可用列及默认方向，
 * 避免保留旧键的 asc/desc 状态造成界面箭头错位及首次点击“日期”死点。
 */
export function resolveEffectiveSortState(
  sortState: SortState,
  availableSortKeys: ReadonlyArray<{ key: SortKey }>,
  fallbackDefault: SortState,
): SortState {
  if (availableSortKeys.some((k) => k.key === sortState.key)) {
    return sortState;
  }
  const fallbackKey = availableSortKeys[0]?.key ?? fallbackDefault.key;
  if (fallbackKey === fallbackDefault.key) {
    return fallbackDefault;
  }
  return {
    key: fallbackKey,
    dir: fallbackKey === "size" || fallbackKey === "magnitude" ? "desc" : "asc",
  };
}

export interface ResolveResultListCapabilitiesInput {
  resourceId: string | null | undefined;
  sourceFamily?: string | null;
  scientificMode?: string | null;
  scenes: readonly SceneRow[];
}

function isSentinel2OrLandsatResource(resourceId: string | null | undefined): boolean {
  const lower = (resourceId ?? "").trim().toLowerCase();
  if (!lower || lower.includes("hls")) return false;
  return (
    lower.includes("sentinel-2") ||
    lower.includes("sentinel_2") ||
    lower.includes(".s2.") ||
    lower.includes("landsat")
  );
}

export function resolveResultListCapabilities({
  resourceId,
  sourceFamily,
  scientificMode,
  scenes,
}: ResolveResultListCapabilitiesInput): ResultListCapabilities {
  const rawDomain = resolveResultListDomain(resourceId, sourceFamily, scientificMode);
  const domain: ResultListDomain =
    resourceId === "auxiliary.xyz-tiles.v1" && scenes.some(isWaybackSceneRow)
      ? "wayback_archive"
      : rawDomain;
  const scenesHaveSpatialKey = scenes.some((scene) => stackKey(scene) !== null);
  const noSpatialKeyDataset = NO_SPATIAL_STACK_KEY_RESOURCE_IDS.has((resourceId ?? "").trim().toLowerCase());
  const supportsStackGrouping =
    (domain === "sar_orbital" || domain === "optical_tiled") &&
    (scenesHaveSpatialKey || !noSpatialKeyDataset);
  const supportsTrackGrouping =
    domain === "sar_orbital"
      ? supportsStackGrouping
      : domain === "optical_tiled"
        ? supportsStackGrouping &&
          (scenes.length > 0
            ? scenes.some((s) => trackKey(s) !== null)
            : isSentinel2OrLandsatResource(resourceId))
        : false;
  const hasScenes = scenes.length > 0;

  const hasDate = hasScenes ? scenes.some(hasAcquisitionDate) : false;
  const hasCloud = hasScenes ? scenes.some((s) => extractCloudCover(s) !== null) : false;
  const hasPath = hasScenes
    ? scenes.some(
        (s) =>
          (typeof s.relative_orbit === "number" && Number.isFinite(s.relative_orbit)) ||
          (typeof s.path === "number" && Number.isFinite(s.path)),
      )
    : false;
  const hasFrame = hasScenes
    ? scenes.some((s) => typeof s.frame === "number" && Number.isFinite(s.frame))
    : false;
  const hasSize = hasScenes ? scenes.some(hasPositiveRemoteSize) : false;
  const hasMag = hasScenes ? scenes.some((s) => extractSceneMagnitude(s) !== null) : false;

  const sortKeys: Array<{ key: SortKey; label: string }> = [];
  const pushSort = (key: SortKey, label: string) => {
    sortKeys.push({ key, label });
  };

  const normalizedResourceId = (resourceId ?? "").trim().toLowerCase();
  const isSwot =
    normalizedResourceId === "science.swot.l2-hr.hydrology.v1" ||
    normalizedResourceId === "swot_l2_hydrology";
  switch (domain) {
    case "sar_orbital":
      if (!hasScenes || hasDate) pushSort("date", t("mapWorkbench.results.date"));
      if (!hasScenes || hasPath) pushSort("relativeOrbit", isSwot ? "Pass" : "Path");
      if (!hasScenes || hasFrame) pushSort("frame", "Frame");
      if (!hasScenes || hasSize) pushSort("size", t("mapWorkbench.results.size"));
      break;
    case "optical_tiled":
      if (!hasScenes || hasDate) pushSort("date", t("mapWorkbench.results.date"));
      if (hasCloud) pushSort("cloud", t("mapWorkbench.results.cloud"));
      if (!hasScenes || hasSize) pushSort("size", t("mapWorkbench.results.size"));
      break;
    case "optical_swath":
      if (!hasScenes || hasDate) pushSort("date", t("mapWorkbench.results.date"));
      if (hasCloud) pushSort("cloud", t("mapWorkbench.results.cloud"));
      if (hasSize) pushSort("size", t("mapWorkbench.results.size"));
      break;
    case "gee":
      if (!hasScenes || hasDate) pushSort("date", t("mapWorkbench.results.date"));
      if (hasCloud) pushSort("cloud", t("mapWorkbench.results.cloud"));
      if (hasSize) pushSort("size", t("mapWorkbench.results.size"));
      break;
    case "keyhole_archive":
      if (!hasScenes || hasDate) pushSort("date", t("mapWorkbench.results.date"));
      if (hasSize) pushSort("size", t("mapWorkbench.results.size"));
      break;
    case "wayback_archive":
      if (!hasScenes || hasDate) pushSort("date", t("mapWorkbench.results.date"));
      break;
    case "earthquake":
      if (!hasScenes || hasDate) pushSort("date", t("mapWorkbench.results.date"));
      if (!hasScenes || hasMag) pushSort("magnitude", t("mapWorkbench.results.magnitude"));
      if (hasSize) pushSort("size", t("mapWorkbench.results.size"));
      break;
    case "orbit":
    case "atmospheric":
      if (!hasScenes || hasDate) pushSort("date", t("mapWorkbench.results.date"));
      if (!hasScenes || hasSize) pushSort("size", t("mapWorkbench.results.size"));
      break;
    case "dem":
      if (hasDate) pushSort("date", t("mapWorkbench.results.date"));
      if (!hasScenes || hasSize) pushSort("size", t("mapWorkbench.results.size"));
      break;
    case "geodesy":
    case "static_thematic":
      if (hasDate) pushSort("date", t("mapWorkbench.results.date"));
      if (hasSize) pushSort("size", t("mapWorkbench.results.size"));
      break;
  }

  const quickFilters: ResultQuickFilterOption[] = [];
  if (scenes.length >= 2) {
    if (domain === "sar_orbital") {
      let ascCount = 0;
      let descCount = 0;
      for (const s of scenes) {
        const dir = normalizeOrbitDirection(s);
        if (dir === "asc") ascCount += 1;
        else if (dir === "desc") descCount += 1;
      }
      if (ascCount > 0 && descCount > 0) {
        quickFilters.push({
          id: "orbit:asc",
          label: t("mapWorkbench.results.quickFilterAsc"),
          count: ascCount,
        });
        quickFilters.push({
          id: "orbit:desc",
          label: t("mapWorkbench.results.quickFilterDesc"),
          count: descCount,
        });
      }
    } else if (
      domain === "optical_tiled" ||
      domain === "optical_swath" ||
      domain === "gee"
    ) {
      let lte10Count = 0;
      let lte30Count = 0;
      for (const s of scenes) {
        const cc = extractCloudCover(s);
        if (cc === null) continue;
        if (cc <= 10) lte10Count += 1;
        if (cc <= 30) lte30Count += 1;
      }
      if (lte10Count > 0 && lte10Count < scenes.length) {
        quickFilters.push({
          id: "cloud:lte10",
          label: t("mapWorkbench.results.quickFilterCloud10"),
          count: lte10Count,
        });
      }
      if (
        lte30Count > 0 &&
        lte30Count < scenes.length &&
        lte30Count !== lte10Count
      ) {
        quickFilters.push({
          id: "cloud:lte30",
          label: t("mapWorkbench.results.quickFilterCloud30"),
          count: lte30Count,
        });
      }
    } else if (domain === "keyhole_archive") {
      let freeCount = 0;
      let paidCount = 0;
      for (const s of scenes) {
        const dl = extractDeclassDownloadable(s);
        if (dl === true) freeCount += 1;
        else if (dl === false) paidCount += 1;
      }
      if (freeCount > 0 && paidCount > 0) {
        quickFilters.push({
          id: "declass:free",
          label: "Free",
          count: freeCount,
        });
        quickFilters.push({
          id: "declass:paid",
          label: "Paid",
          count: paidCount,
        });
      }
    } else if (domain === "wayback_archive") {
      let changedCount = 0;
      for (const s of scenes) {
        if (extractWaybackHasLocalChange(s)) changedCount += 1;
      }
      if (changedCount > 0 && changedCount < scenes.length) {
        quickFilters.push({
          id: "wayback:changed",
          label: t("mapWorkbench.results.quickFilterWaybackChanged"),
          count: changedCount,
        });
      }
    } else if (domain === "earthquake") {
      let gte5Count = 0;
      let gte6Count = 0;
      for (const s of scenes) {
        const mag = extractSceneMagnitude(s);
        if (mag === null) continue;
        if (mag >= 5) gte5Count += 1;
        if (mag >= 6) gte6Count += 1;
      }
      if (gte5Count > 0 && gte5Count < scenes.length) {
        quickFilters.push({
          id: "mag:gte5",
          label: t("mapWorkbench.results.quickFilterMag5"),
          count: gte5Count,
        });
      }
      if (
        gte6Count > 0 &&
        gte6Count < scenes.length &&
        gte6Count !== gte5Count
      ) {
        quickFilters.push({
          id: "mag:gte6",
          label: t("mapWorkbench.results.quickFilterMag6"),
          count: gte6Count,
        });
      }
    }
  }

  return {
    domain,
    supportsStackGrouping,
    supportsTrackGrouping,
    defaultSort: defaultSortForDomain(domain),
    sortKeys,
    quickFilters,
  };
}

export function applyResultQuickFilter(
  scenes: readonly SceneRow[],
  filterId: ResultQuickFilterId,
): SceneRow[] {
  if (filterId === "all") return [...scenes];
  return scenes.filter((scene) => {
    switch (filterId) {
      case "orbit:asc":
        return normalizeOrbitDirection(scene) === "asc";
      case "orbit:desc":
        return normalizeOrbitDirection(scene) === "desc";
      case "cloud:lte10": {
        const cc = extractCloudCover(scene);
        return cc !== null && cc <= 10;
      }
      case "cloud:lte30": {
        const cc = extractCloudCover(scene);
        return cc !== null && cc <= 30;
      }
      case "declass:free":
        return extractDeclassDownloadable(scene) === true;
      case "declass:paid":
        return extractDeclassDownloadable(scene) === false;
      case "wayback:changed":
        return extractWaybackHasLocalChange(scene);
      case "mag:gte5": {
        const mag = extractSceneMagnitude(scene);
        return mag !== null && mag >= 5;
      }
      case "mag:gte6": {
        const mag = extractSceneMagnitude(scene);
        return mag !== null && mag >= 6;
      }
      default:
        return true;
    }
  });
}
