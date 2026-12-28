/**
 * companionDownloadLogic.ts
 * 配套下载纯逻辑模块
 */

import type { SceneRow, Bbox } from "./bridge.ts";
import { getStorage } from "./webStorage.ts";

export type AuxiliaryExtentMode = "study_area" | "scene_coverage" | "redraw_on_map";

export interface CompanionState {
  preciseOrbit: boolean;
  dem: boolean;
  demConvertToWgs84Ellipsoid?: boolean;
  demExportSarscape?: boolean;
  gacos: boolean;
  extentMode: AuxiliaryExtentMode;
}

export interface OrbitMatchSummary {
  totalScenes: number;
  matchedCount: number;
  pendingCount: number;
  isSentinel1: boolean;
}

export interface DemEstimateSummary {
  estimatedTiles: number;
  resolution: string;
}

export interface GacosEstimateSummary {
  uniqueDateCount: number;
  requestCount: number;
  dateBatches: number;
  spatialBlocks: number;
}

export const COMPANION_STORAGE_KEY_PREFIX = "sp_companion_pref_";

const DERIVED_SAR_INTERFEROGRAM_RESOURCE_IDS = new Set([
  "science.aria.s1-gunw.v1",
  "science.opera.disp-s1.v1",
  "science.comet.licsar.v1",
]);

const ELIGIBLE_SENTINEL1_ORBIT_RESOURCE_IDS = new Set([
  "science.sentinel-1.standard.v1",
  "science.sentinel-1.slc-burst.v1",
  "asf.sentinel1",
  "sentinel1_slc",
  "sentinel1_burst",
  "sentinel1_grd",
  "sentinel-1",
  "sentinel-1 slc",
  "sentinel-1 burst",
  "sentinel-1 grd",
]);

const NON_SENTINEL1_ORBIT_PRODUCT_TYPES = new Set([
  "RSLC",
  "GSLC",
  "GCOV",
  "GUNW",
  "GOFF",
  "RIFG",
  "RUNW",
  "ROFF",
  "SME2",
  "RTC",
  "RTC-S1",
  "DISP-S1",
  "S2MSI1C",
  "S2MSI2A",
  "L2A",
  "L1C",
  "L2SP",
  "LISS",
  "LISS4",
]);

const NON_SENTINEL1_DATASET_PREFIXES = [
  "sar.nisar.",
  "science.nisar.",
  "asf.nisar.",
  "science.swot.",
  "science.alos",
  "sar.alos",
  "science.opera.",
  "sar.opera.",
  "science.aria.",
  "science.comet.",
  "sar.comet.",
  "science.mpc.",
  "science.aws.",
  "science.sentinel-2.",
  "optical.sentinel-2.",
  "optical.sentinel2.",
  "science.sentinel-3.",
  "optical.sentinel-3.",
  "science.landsat.",
  "optical.landsat.",
  "science.hls.",
  "optical.hls.",
  "science.isro.",
  "science.dlr.",
  "science.nasa.",
  "science.gee.",
  "science.usgs.",
  "science.esa.",
  "science.jrc.",
  "science.modis.",
  "dem.",
  "orbit.",
  "atmospheric.",
  "auxiliary.",
  "event.",
  "geodesy.",
];

const NON_SAR_COMPANION_RESOURCE_PREFIXES = [
  "dem.",
  "atmospheric.",
  "auxiliary.",
  "orbit.",
  "open.",
  "geodesy.",
  "event.",
  "ionospheric.",
  "science.gee.",
  "science.isro.irs1a.",
  "science.isro.resourcesat.",
  "science.sentinel-2.",
  "science.sentinel-3.",
  "science.landsat.",
  "science.hls.",
  "science.dlr.enmap.",
  "science.nasa.",
  "science.swot.",
  "science.modis.",
  "science.esa.",
  "science.jrc.",
  "science.whu.",
  "science.overture.",
  "science.noaa.",
  "science.tum.",
  "science.gebco.",
  "science.usgs.declass.",
];

function sceneOrbitMetaString(scene: SceneRow, key: string): string {
  const meta = scene.native_metadata as Record<string, unknown> | null | undefined;
  if (meta && typeof meta === "object" && typeof meta[key] === "string") {
    return (meta[key] as string).trim();
  }
  const props =
    meta && typeof meta === "object" && meta.properties && typeof meta.properties === "object"
      ? (meta.properties as Record<string, unknown>)
      : null;
  if (props && typeof props[key] === "string") {
    return (props[key] as string).trim();
  }
  return "";
}

/**
 * 判断是否为适用欧空局精密轨道（POEORB）的 Sentinel-1 原始雷达数据源。
 * 采用严格正向白名单，杜绝 `irs1a` 等子串误命中以及 `orbit.*` / `science.gee.*` 污染。
 */
export function isSentinel1Resource(resourceId?: string | null): boolean {
  if (!resourceId) return false;
  const s = resourceId.toLowerCase().trim();
  if (!s) return false;
  if (
    s.startsWith("orbit.") ||
    s.startsWith("science.gee.") ||
    s.startsWith("dem.") ||
    s.startsWith("atmospheric.") ||
    s.startsWith("auxiliary.") ||
    s.startsWith("event.") ||
    s.startsWith("geodesy.")
  ) {
    return false;
  }
  if (
    s === "science.aws.sentinel-1-grd.v1" ||
    s === "science.opera.rtc-s1.v1" ||
    s === "science.mpc.sentinel-1-rtc.v1" ||
    DERIVED_SAR_INTERFEROGRAM_RESOURCE_IDS.has(s)
  ) {
    return false;
  }
  if (ELIGIBLE_SENTINEL1_ORBIT_RESOURCE_IDS.has(s)) {
    return true;
  }
  if (
    (s.startsWith("sar.sentinel-1.") || s.startsWith("sar.sentinel1.")) &&
    !s.includes("rtc") &&
    !s.includes("disp") &&
    !s.includes("gunw") &&
    !s.includes("licsar")
  ) {
    return true;
  }
  return false;
}

/**
 * 正向判断单景 SceneRow 是否属于真正适用欧空局 POEORB 的 Sentinel-1 原始雷达影像。
 */
export function isSentinel1OrbitScene(scene?: SceneRow | null): boolean {
  if (!scene) return false;
  const idStr = [scene.scene_id || "", scene.file_name || "", scene.product_key || ""]
    .join(" ")
    .trim();
  const idUpper = idStr.toUpperCase();
  if (idStr.startsWith("gee-") || idStr.startsWith("wayback::")) return false;
  if (
    /\b(NISAR_|SWOT_|ALOS2|ALPSRP|S2[ABC]_|S3[AB]_|L[CETM]0[45789]_|HLS\.|OPERA_L|S1-GUNW|IRS1A|IRS-1A|EOS04|EOS-04|RESOURCESAT|ENMAP|EMIT_|ECOSTRESS|ECO_L2T|LICSAR|MPC_S1_RTC|SENTINEL-1-RTC|VNP46A)/.test(
      idUpper,
    )
  ) {
    return false;
  }

  const datasets = [
    typeof scene.sar_product?.dataset === "string" ? scene.sar_product.dataset : "",
    typeof (scene as unknown as Record<string, unknown>).dataset === "string"
      ? String((scene as unknown as Record<string, unknown>).dataset)
      : "",
    sceneOrbitMetaString(scene, "logical_dataset"),
    sceneOrbitMetaString(scene, "dataset"),
  ]
    .map((d) => d.trim().toLowerCase())
    .filter(Boolean);
  for (const ds of datasets) {
    if (NON_SENTINEL1_DATASET_PREFIXES.some((prefix) => ds.startsWith(prefix))) {
      return false;
    }
    if (ds.includes("rtc") || ds.includes("disp") || ds.includes("gunw") || ds.includes("licsar")) {
      return false;
    }
  }

  const productTypeUpper = (scene.product_type || "").trim().toUpperCase();
  if (productTypeUpper && NON_SENTINEL1_ORBIT_PRODUCT_TYPES.has(productTypeUpper)) {
    return false;
  }
  if (productTypeUpper.includes("RTC") || productTypeUpper.includes("DISP")) {
    return false;
  }

  const platform = (scene.platform || "").trim();
  const platformUpper = platform.toUpperCase();
  if (platformUpper) {
    const isS1Platform =
      /\bSENTINEL[-_\s]?1[ABCD]?\b/.test(platformUpper) || /^S1[ABCD]?$/.test(platformUpper);
    if (!isS1Platform) return false;
  }

  if (datasets.some((ds) => isSentinel1Resource(ds))) return true;
  if (platformUpper && (/\bSENTINEL[-_\s]?1[ABCD]?\b/.test(platformUpper) || /^S1[ABCD]?$/.test(platformUpper))) {
    return true;
  }
  if (
    /\bS1[ABCD]_(IW|EW|SM|WV)_(SLC|GRD)/.test(idUpper) ||
    /\bS1_[0-9]+_(IW|EW)\d?_.*_BURST\b/.test(idUpper)
  ) {
    return true;
  }
  return false;
}

/**
 * 统一的 Sentinel-1 POEORB 适用性门控（SSOT）：
 * 既要求数据源位于正向白名单，又要求（存在已加载/已勾选场景时）每一景都经正向确认为 Sentinel-1。
 */
export function areScenesEligibleForSentinel1Orbit(
  scenes: readonly SceneRow[],
  resourceId?: string | null,
): boolean {
  if (!isSentinel1Resource(resourceId)) return false;
  if (scenes.length === 0) return true;
  return scenes.every((scene) => isSentinel1OrbitScene(scene));
}

/**
 * 判断数据源是否属于支持伴随下载的雷达家族（Sentinel-1、NISAR L/S、ALOS-1/2、OPERA/ARIA/LiCSAR 等）
 */
export function isSarCompanionResource(
  resourceId?: string | null,
  family?: string | null
): boolean {
  const s = (resourceId || "").toLowerCase().trim();
  if (!s) return family === "sar";
  if (
    s === "gem_active_faults" ||
    NON_SAR_COMPANION_RESOURCE_PREFIXES.some((prefix) => s.startsWith(prefix))
  ) {
    return false;
  }
  if (family === "optical" || family === "dem" || family === "open") {
    return false;
  }
  if (family === "sar") return true;
  return (
    s.includes("sentinel-1") ||
    s.includes("sentinel1") ||
    s.includes("nisar") ||
    s.includes("alos") ||
    s.includes("opera.disp-s1") ||
    s.includes("aria.s1-gunw") ||
    s.includes("comet.licsar") ||
    s.includes("radarsat") ||
    s.includes("seasat") ||
    s.includes("ers") ||
    s.includes("envisat")
  );
}

/**
 * 获取本地偏好记忆中的 30m 参考 DEM 伴随开关（全部雷达适用，默认 false）
 */
export function getSavedCompanionDemPreference(resourceId: string): boolean {
  if (!isSarCompanionResource(resourceId)) return false;
  try {
    const storage = getStorage();
    if (!storage) return false;
    const key = `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_dem`;
    const val = storage.getItem(key);
    if (val !== null) return val === "true";
  } catch {
    // Fail-closed safely
  }
  return false;
}

/**
 * 保存本地偏好记忆中的 30m 参考 DEM 伴随开关
 */
export function setSavedCompanionDemPreference(resourceId: string, enabled: boolean): void {
  try {
    const storage = getStorage();
    if (!storage) return;
    const key = `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_dem`;
    storage.setItem(key, String(enabled));
  } catch {
    // Fail-closed safely
  }
}

export async function startCompanionDemForExplicitBbox(
  bbox: Bbox,
  outputDir: string,
  options: {
    convertToWgs84Ellipsoid: boolean;
    exportSarscape: boolean;
    allowExplicitBboxOverride?: boolean;
  },
  startDemDownloadBboxFn: (
    west: number,
    east: number,
    south: number,
    north: number,
    outputDir: string,
    dataset: string,
    keySource: string,
    convert: boolean,
    provider: string,
    options: {
      convertToWgs84Ellipsoid: boolean;
      exportSarscape: boolean;
      allowExplicitBboxOverride?: boolean;
    },
  ) => Promise<{ ok: boolean; code?: string | null; error?: string | null }>,
): Promise<{ ok: boolean; code?: string | null; error?: string | null }> {
  const anyGisWork = options.convertToWgs84Ellipsoid || options.exportSarscape;
  const res = await startDemDownloadBboxFn(
    bbox.west,
    bbox.east,
    bbox.south,
    bbox.north,
    outputDir,
    "COP30",
    "auto",
    anyGisWork,
    "auto",
    options,
  );
  if (res && res.ok) {
    return { ok: true };
  }
  if (res && res.code === "DEM_AOI_BBOX_STALE") {
    return {
      ok: false,
      code: "DEM_AOI_BBOX_STALE",
      error:
        "伴随 DEM 范围与当前研究区 AOI 不一致（当前桌面端仅支持按已绑定研究区 AOI 创建 DEM 任务）；请切换伴随范围为「研究区范围」或先更新研究区后再试。",
    };
  }
  return res;
}

export function getSavedCompanionDemExportOptions(resourceId: string): {
  convertToWgs84Ellipsoid: boolean;
  exportSarscape: boolean;
} {
  const defaults = { convertToWgs84Ellipsoid: true, exportSarscape: true };
  if (!isSarCompanionResource(resourceId)) return defaults;
  try {
    const storage = getStorage();
    if (!storage) return defaults;
    const wgs84Raw = storage.getItem(`${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_dem_wgs84`);
    const sarscapeRaw = storage.getItem(`${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_dem_sarscape`);
    return {
      convertToWgs84Ellipsoid: wgs84Raw === null ? true : wgs84Raw === "true",
      exportSarscape: sarscapeRaw === null ? true : sarscapeRaw === "true",
    };
  } catch {
    return defaults;
  }
}

export function setSavedCompanionDemExportOptions(
  resourceId: string,
  options: { convertToWgs84Ellipsoid: boolean; exportSarscape: boolean },
): void {
  try {
    const storage = getStorage();
    if (!storage) return;
    storage.setItem(
      `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_dem_wgs84`,
      String(options.convertToWgs84Ellipsoid),
    );
    storage.setItem(
      `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_dem_sarscape`,
      String(options.exportSarscape),
    );
  } catch {
    // Fail-closed safely
  }
}

/**
 * 判断是否默认勾选精密轨道（SLC/Burst 默认 true，GRD 默认 false）
 */
export function getDefaultPreciseOrbit(resourceId?: string | null, productType?: string | null): boolean {
  if (!isSentinel1Resource(resourceId)) return false;
  const prod = (productType || "").toUpperCase();
  if (prod.includes("GRD")) return false;
  return true;
}

/**
 * 获取本地偏好记忆中的精密轨道设置
 */
export function getSavedCompanionOrbitPreference(resourceId: string, productType?: string): boolean {
  if (!isSentinel1Resource(resourceId)) return false;
  try {
    const storage = getStorage();
    if (!storage) return getDefaultPreciseOrbit(resourceId, productType);
    const key = `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_orbit`;
    const val = storage.getItem(key);
    if (val !== null) return val === "true";
  } catch {
    // Fail-closed to default
  }
  return getDefaultPreciseOrbit(resourceId, productType);
}

/**
 * 保存本地偏好记忆中的精密轨道设置
 */
export function setSavedCompanionOrbitPreference(resourceId: string, enabled: boolean): void {
  try {
    const storage = getStorage();
    if (!storage) return;
    const key = `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_orbit`;
    storage.setItem(key, String(enabled));
  } catch {
    // Fail-closed safely
  }
}

/**
 * 获取本地偏好记忆中的 GACOS 大气延迟设置（雷达光源适用，默认 false）
 */
export function getSavedCompanionGacosPreference(resourceId: string): boolean {
  if (!isSarCompanionResource(resourceId)) return false;
  try {
    const storage = getStorage();
    if (!storage) return false;
    const key = `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_gacos`;
    const val = storage.getItem(key);
    if (val !== null) return val === "true";
  } catch {
    // Fail-closed to default
  }
  return false;
}

/**
 * 保存本地偏好记忆中的 GACOS 大气延迟设置
 */
export function setSavedCompanionGacosPreference(resourceId: string, enabled: boolean): void {
  try {
    const storage = getStorage();
    if (!storage) return;
    const key = `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_gacos`;
    storage.setItem(key, String(enabled));
  } catch {
    // Fail-closed safely
  }
}

/**
 * 获取本地偏好记忆中的辅助数据范围模式（默认 study_area）
 */
export function getSavedCompanionExtentMode(resourceId: string): AuxiliaryExtentMode {
  try {
    const storage = getStorage();
    if (!storage) return "study_area";
    const key = `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_extent_mode`;
    const val = storage.getItem(key);
    if (val === "study_area" || val === "scene_coverage" || val === "redraw_on_map") {
      return val;
    }
  } catch {
    // Fail-closed safely
  }
  return "study_area";
}

/**
 * 保存本地偏好记忆中的辅助数据范围模式
 */
export function setSavedCompanionExtentMode(resourceId: string, mode: AuxiliaryExtentMode): void {
  try {
    const storage = getStorage();
    if (!storage) return;
    const key = `${COMPANION_STORAGE_KEY_PREFIX}${resourceId}_extent_mode`;
    storage.setItem(key, mode);
  } catch {
    // Fail-closed safely
  }
}

/**
 * 计算精密轨道匹配情况
 * 规则：采集时间距今 >= 20 天发布 POEORB；< 20 天为尚未发布（待补）
 */
export function calculateOrbitMatch(
  scenes: SceneRow[],
  resourceId?: string | null,
  referenceNow: number = Date.now()
): OrbitMatchSummary {
  const isS1 = isSentinel1Resource(resourceId);
  if (!isS1 || scenes.length === 0) {
    return {
      totalScenes: scenes.length,
      matchedCount: 0,
      pendingCount: 0,
      isSentinel1: isS1,
    };
  }

  const twentyDaysMs = 20 * 24 * 60 * 60 * 1000;
  let matched = 0;
  let pending = 0;

  for (const scene of scenes) {
    const dateStr = (scene.acquisition_datetime || (scene as any).acquisition_date || (scene as any).start_time) || (scene as any).start_time || "";
    if (!dateStr) {
      matched += 1;
      continue;
    }
    const t = new Date(dateStr).getTime();
    if (isNaN(t) || referenceNow - t >= twentyDaysMs) {
      matched += 1;
    } else {
      pending += 1;
    }
  }

  return {
    totalScenes: scenes.length,
    matchedCount: matched,
    pendingCount: pending,
    isSentinel1: isS1,
  };
}

/**
 * 将可能的数组形式 [west, south, east, north] 或 Bbox 对象归一化为标准 Bbox
 */
export function normalizeBbox(b: Bbox | number[] | null | undefined): Bbox | null {
  if (!b) return null;
  if (Array.isArray(b) && b.length >= 4 && typeof b[0] === "number") {
    return {
      west: Number(b[0]),
      south: Number(b[1]),
      east: Number(b[2]),
      north: Number(b[3]),
      crs: "EPSG:4326",
    };
  }
  if (typeof (b as Bbox).west === "number") {
    return b as Bbox;
  }
  return null;
}

/**
 * 计算两个或多个 Bbox 的并集外包框
 */
export function unionBboxes(bboxes: (Bbox | number[] | null | undefined)[]): Bbox | null {
  const valid = bboxes.map(normalizeBbox).filter((b): b is Bbox => Boolean(b));
  if (valid.length === 0) return null;

  let west = valid[0].west;
  let south = valid[0].south;
  let east = valid[0].east;
  let north = valid[0].north;

  for (let i = 1; i < valid.length; i++) {
    west = Math.min(west, valid[i].west);
    south = Math.min(south, valid[i].south);
    east = Math.max(east, valid[i].east);
    north = Math.max(north, valid[i].north);
  }

  return { west, south, east, north, crs: valid[0].crs || "EPSG:4326" };
}

/**
 * 从 GeoJSON 对象（Polygon / MultiPolygon / Feature / FeatureCollection）提取外包框
 */
export function geojsonToBbox(geometry: Record<string, unknown> | null | undefined): Bbox | null {
  if (!geometry || typeof geometry !== "object") return null;

  let minLon = Infinity;
  let minLat = Infinity;
  let maxLon = -Infinity;
  let maxLat = -Infinity;
  let count = 0;

  const visitCoords = (coords: unknown): void => {
    if (!Array.isArray(coords)) return;
    if (
      coords.length >= 2 &&
      typeof coords[0] === "number" &&
      typeof coords[1] === "number" &&
      Number.isFinite(coords[0]) &&
      Number.isFinite(coords[1])
    ) {
      const lon = coords[0];
      const lat = coords[1];
      if (lon < minLon) minLon = lon;
      if (lon > maxLon) maxLon = lon;
      if (lat < minLat) minLat = lat;
      if (lat > maxLat) maxLat = lat;
      count += 1;
      return;
    }
    for (const item of coords) {
      visitCoords(item);
    }
  };

  const visitGeojson = (node: unknown): void => {
    if (!node || typeof node !== "object") return;
    const rec = node as Record<string, unknown>;
    if (Array.isArray(rec.coordinates)) {
      visitCoords(rec.coordinates);
    }
    if (rec.geometry && typeof rec.geometry === "object") {
      visitGeojson(rec.geometry);
    }
    if (Array.isArray(rec.features)) {
      for (const f of rec.features) {
        visitGeojson(f);
      }
    }
    if (Array.isArray(rec.geometries)) {
      for (const g of rec.geometries) {
        visitGeojson(g);
      }
    }
  };

  visitGeojson(geometry);
  if (count === 0 || !(minLon < maxLon) || !(minLat < maxLat)) {
    return null;
  }
  return {
    west: minLon,
    south: minLat,
    east: maxLon,
    north: maxLat,
    crs: "EPSG:4326",
  };
}

/**
 * 从单个 SceneRow 提取外包框（依次检查 footprint_bbox、sar_product.footprint_bbox、footprint_geojson）
 */
export function extractSceneBbox(scene: SceneRow): Bbox | null {
  const direct = normalizeBbox(scene.footprint_bbox as Bbox | number[] | null | undefined);
  if (direct) return direct;
  const sarBbox = normalizeBbox(
    (scene as unknown as { sar_product?: { footprint_bbox?: Bbox | number[] | null } }).sar_product
      ?.footprint_bbox
  );
  if (sarBbox) return sarBbox;
  return geojsonToBbox(scene.footprint_geojson as Record<string, unknown> | null | undefined);
}

/**
 * 构造强类型的全批次并集外包框合成 SceneRow（使用标准 footprint_bbox，供 extractSceneBbox 识别）
 */
export function buildAllMatchUnionEnvelopeScene(
  bbox?: readonly number[] | null
): SceneRow | null {
  if (
    !Array.isArray(bbox) ||
    bbox.length !== 4 ||
    !bbox.every((n) => typeof n === "number" && Number.isFinite(n))
  ) {
    return null;
  }
  const [west, south, east, north] = bbox;
  if (west >= east || south >= north) {
    return null;
  }
  return {
    scene_id: "all-matching-union-envelope",
    footprint_bbox: {
      west,
      south,
      east,
      north,
      crs: "EPSG:4326",
    },
  } as SceneRow;
}

/**
 * 从 SceneRow 列表中提取外包框
 */
export function scenesCoverageBbox(scenes: SceneRow[]): Bbox | null {
  const bboxes = scenes
    .map((s) => extractSceneBbox(s))
    .filter((b): b is Bbox => Boolean(b));
  return unionBboxes(bboxes);
}

/**
 * 将 Bbox 限制在单次请求最大跨度内（默认 9.8°，留出 0.05°×2 缓冲后不超 GACOS 10° 上限）
 */
export function clampBboxToMaxSpan(bbox: Bbox, maxSpanDegrees = 9.8): Bbox {
  let { west, south, east, north } = bbox;
  const width = east - west;
  const height = north - south;
  if (width > maxSpanDegrees) {
    const centerLon = (west + east) / 2;
    west = centerLon - maxSpanDegrees / 2;
    east = centerLon + maxSpanDegrees / 2;
  }
  if (height > maxSpanDegrees) {
    const centerLat = (south + north) / 2;
    south = centerLat - maxSpanDegrees / 2;
    north = centerLat + maxSpanDegrees / 2;
  }
  return { west, south, east, north, crs: bbox.crs || "EPSG:4326" };
}

/**
 * 根据所选模式计算有效的辅助数据范围 Bbox。
 * 当 `options.envelopeScenes === true`（例如 Sentinel-1 Burst 启用 `.SAFE` 重构并补齐相邻 Burst）时，
 * 始终将所有最终有效影像的外包框并入结果，确保伴随 DEM / GACOS 100% 包络最终 `.SAFE` 空间范围，
 * 且不缩小原有研究区 AOI。
 */
export function resolveAuxiliaryExtent(
  mode: AuxiliaryExtentMode,
  studyArea: Bbox | number[] | null,
  scenes: SceneRow[],
  customRedrawBbox?: Bbox | number[] | null,
  options?: { envelopeScenes?: boolean }
): Bbox | null {
  const normalizedStudyArea = normalizeBbox(studyArea);
  const normalizedCustom = normalizeBbox(customRedrawBbox);
  const scBbox = scenesCoverageBbox(scenes);
  let baseExtent: Bbox | null;
  if (mode === "redraw_on_map" && normalizedCustom) {
    baseExtent = normalizedCustom;
  } else if (mode === "scene_coverage") {
    baseExtent = scBbox || normalizedStudyArea;
  } else {
    // study_area 模式：若有 studyArea 则带轻微缓冲（或直接使用）
    baseExtent = normalizedStudyArea || scBbox;
  }
  if (options?.envelopeScenes && scBbox) {
    return unionBboxes([baseExtent, scBbox]);
  }
  return baseExtent;
}

/**
 * 将 Bbox 转换为 GeoJSON Polygon 几何对象
 */
export function bboxToPolygonGeojson(bbox: Bbox): Record<string, unknown> {
  const { west, south, east, north } = bbox;
  return {
    type: "Polygon",
    coordinates: [
      [
        [west, south],
        [east, south],
        [east, north],
        [west, north],
        [west, south],
      ],
    ],
  };
}

/**
 * 根据辅助数据范围模式解析用于 GACOS / DEM 的 GeoJSON 几何体。
 * 当 `options.envelopeScenes === true` 时，返回严格包络研究区与所有最终有效 Burst 并集的外包多边形。
 */
export function resolveAuxiliaryExtentGeojson(
  mode: AuxiliaryExtentMode,
  studyAreaGeometry: Record<string, unknown> | null | undefined,
  studyAreaBbox: Bbox | number[] | null | undefined,
  scenes: SceneRow[],
  options?: { envelopeScenes?: boolean }
): Record<string, unknown> | null {
  const MAX_SAFE_GACOS_SPAN = 9.8;
  if (options?.envelopeScenes) {
    const scBbox = scenesCoverageBbox(scenes);
    const aoiBbox =
      normalizeBbox(studyAreaBbox) ??
      (studyAreaGeometry && Object.keys(studyAreaGeometry).length > 0
        ? geojsonToBbox(studyAreaGeometry)
        : null);
    const merged =
      mode === "scene_coverage"
        ? (scBbox ?? aoiBbox)
        : unionBboxes([aoiBbox, scBbox]);
    if (merged) {
      return bboxToPolygonGeojson(clampBboxToMaxSpan(merged, MAX_SAFE_GACOS_SPAN));
    }
  }
  if (mode === "study_area" && studyAreaGeometry && Object.keys(studyAreaGeometry).length > 0) {
    const geomBbox = geojsonToBbox(studyAreaGeometry);
    if (
      geomBbox &&
      geomBbox.east - geomBbox.west <= MAX_SAFE_GACOS_SPAN &&
      geomBbox.north - geomBbox.south <= MAX_SAFE_GACOS_SPAN
    ) {
      return studyAreaGeometry;
    }
    // 若行政区几何包含远端飞地或跨度超过 10° 上限，优先退回已选影像覆盖范围或裁剪后的外包框
    const scBbox = scenesCoverageBbox(scenes);
    if (
      scBbox &&
      scBbox.east - scBbox.west <= MAX_SAFE_GACOS_SPAN &&
      scBbox.north - scBbox.south <= MAX_SAFE_GACOS_SPAN
    ) {
      return bboxToPolygonGeojson(scBbox);
    }
    if (geomBbox) {
      return bboxToPolygonGeojson(clampBboxToMaxSpan(geomBbox, MAX_SAFE_GACOS_SPAN));
    }
  }
  const extent = resolveAuxiliaryExtent(mode, studyAreaBbox ?? null, scenes, undefined, options);
  if (extent) {
    return bboxToPolygonGeojson(clampBboxToMaxSpan(extent, MAX_SAFE_GACOS_SPAN));
  }
  if (studyAreaGeometry && Object.keys(studyAreaGeometry).length > 0) {
    const geomBbox = geojsonToBbox(studyAreaGeometry);
    return geomBbox
      ? bboxToPolygonGeojson(clampBboxToMaxSpan(geomBbox, MAX_SAFE_GACOS_SPAN))
      : studyAreaGeometry;
  }
  return null;
}

/**
 * 估算 Copernicus 30m DEM 瓦片数量（1°×1° 瓦片网格）
 */
export function estimateDemTiles(extent: Bbox | null): DemEstimateSummary {
  if (!extent) {
    return { estimatedTiles: 4, resolution: "Copernicus 30 m" };
  }

  const w = Math.floor(extent.west);
  const e = Math.ceil(extent.east);
  const s = Math.floor(extent.south);
  const n = Math.ceil(extent.north);

  const lonSpan = Math.max(1, Math.abs(e - w));
  const latSpan = Math.max(1, Math.abs(n - s));

  const tiles = lonSpan * latSpan;
  return {
    estimatedTiles: Math.max(1, tiles),
    resolution: "Copernicus 30 m",
  };
}

/**
 * 计算 GACOS 申请批次（严格依据 §7 新问题 lines 234）
 * 规则：
 * 1. 每次申请不超过 20 个唯一日期：dateBatches = Math.ceil(dates.length / 20)
 * 2. 单块范围不超过 10°×10°：spatialBlocks = Math.ceil((east - west) / 10) * Math.ceil((north - south) / 10)
 * 3. 总申请次数 = dateBatches * spatialBlocks
 */
export function estimateGacosRequests(
  scenes: SceneRow[],
  extent: Bbox | null
): GacosEstimateSummary {
  // 1. 统计唯一采集日期
  const dateSet = new Set<string>();
  for (const scene of scenes) {
    const raw = (scene.acquisition_datetime || (scene as any).acquisition_date || (scene as any).start_time) || (scene as any).start_time;
    if (raw) {
      // 提取 YYYY-MM-DD
      const datePart = raw.slice(0, 10);
      if (datePart) dateSet.add(datePart);
    }
  }

  const uniqueDateCount = Math.max(1, dateSet.size);
  const dateBatches = Math.max(1, Math.ceil(uniqueDateCount / 20));

  // 2. 空间切块（每块最大 10°×10°）
  let spatialBlocks = 1;
  if (extent) {
    const lonSpan = Math.max(0.1, Math.abs(extent.east - extent.west));
    const latSpan = Math.max(0.1, Math.abs(extent.north - extent.south));
    const lonBlocks = Math.max(1, Math.ceil(lonSpan / 10));
    const latBlocks = Math.max(1, Math.ceil(latSpan / 10));
    spatialBlocks = lonBlocks * latBlocks;
  }

  const requestCount = dateBatches * spatialBlocks;

  return {
    uniqueDateCount,
    requestCount,
    dateBatches,
    spatialBlocks,
  };
}

/**
 * 合并主任务警告与多个配套下载警告（如精密轨道、GACOS、参考 DEM），保持顺序、去重且不互相覆盖。
 */
export function mergeCompanionWarnings(
  parts: ReadonlyArray<string | null | undefined>
): string | null {
  const seen = new Set<string>();
  const ordered: string[] = [];
  for (const part of parts) {
    const trimmed = typeof part === "string" ? part.trim() : "";
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    ordered.push(trimmed);
  }
  return ordered.length > 0 ? ordered.join("；") : null;
}
