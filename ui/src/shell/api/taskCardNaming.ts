import { t } from "../../i18n/index.ts";
import {
  taskDeliveryProvider,
  sarTaskDatasetLabel,
} from "../../lib/sarTaskDisplayName.ts";

export const CANONICAL_DEM_DISPLAY_NAME_MAP: Readonly<Record<string, string>> = {
  COP30: "Copernicus DEM 30m (GLO-30)",
  COP90: "Copernicus DEM 90m (GLO-90)",
  FABDEM: "FABDEM 30m 去林冠地面高程",
  NASADEM: "NASADEM 30m 全球高程",
  SRTMGL1: "SRTM GL1 30m 高程",
  SRTM_GL1: "SRTM GL1 30m 高程",
  SRTM_GL1_ELLIPSOIDAL: "SRTM GL1 椭球高 (30m)",
  SRTMGL3: "SRTM GL3 90m 高程",
  SRTM_GL3: "SRTM GL3 90m 高程",
  AW3D30: "ALOS World 3D 30m (AW3D30)",
  AW3D30_ELLIPSOIDAL: "ALOS World 3D 椭球高 (AW3D30)",
  ASTER_GDEM: "ASTER GDEM v3 30m",
  ASTER_GDEM_V3: "ASTER GDEM v3 30m",
  ASTGTM: "ASTER GDEM v3 30m",
  GEM15: "GEM-15 全球高程 (15m)",
  GEM15_DTM: "GEM-15 DTM 地形高程 (15m)",
  GEM15_DSM: "GEM-15 DSM 地表高程 (15m)",
  NISAR_DEM: "NISAR Copernicus DEM",
  REMA: "REMA 南极高程模型",
  ARCTICDEM: "ArcticDEM 北极高程模型",
  ETOPO: "NOAA ETOPO 全球高程",
  NOAA_ETOPO_2022: "NOAA ETOPO 2022 全球高程",
  GEBCO: "GEBCO 全球海洋水深地形",
  GEBCO_2026: "GEBCO 2026 全球海洋水深地形",
};

const CANONICAL_DEM_DATASET_REGEX =
  /^(cop30|cop90|fabdem|nasadem|srtmgl1|srtm_gl1|srtm_gl1_ellipsoidal|srtmgl3|srtm_gl3|aw3d30|aw3d30_ellipsoidal|aster_gdem|aster_gdem_v3|astgtm|gem15|gem15_dtm|gem15_dsm|nisar_dem|rema|arcticdem|etopo|noaa_etopo_2022|gebco|gebco_2026|open_dem_tiles)$/i;

export function isCanonicalDemDatasetId(datasetId: string | null | undefined): boolean {
  const trimmed = (datasetId || "").trim();
  if (!trimmed) return false;
  if (trimmed.toLowerCase().startsWith("dem.")) return true;
  return CANONICAL_DEM_DATASET_REGEX.test(trimmed);
}

export function isDemTaskSummary(summary: {
  dataset_id?: string | null;
  provider_id?: string | null;
  operation?: { kind?: string | null; approved_worker_operation?: string | null } | null;
}): boolean {
  const providerLower = (summary.provider_id || "").trim().toLowerCase();
  const approvedOp = (summary.operation?.approved_worker_operation || "").trim().toLowerCase();
  return (
    isCanonicalDemDatasetId(summary.dataset_id) ||
    providerLower === "compat.dem" ||
    providerLower.startsWith("dem.") ||
    summary.operation?.kind === "dem" ||
    approvedOp === "dem_download" ||
    approvedOp === "dem_convert"
  );
}

export function humanTaskLabel(params: {
  provider_id?: string | null;
  dataset_id?: string | null;
  selected_count?: number | null;
  scene_count?: number | null;
  task_id?: string | null;
  task_type?: string | null;
}): { title: string; subtitle: string } {
  const providerInfo = taskDeliveryProvider({
    provider_id: params.provider_id,
    dataset_id: params.dataset_id,
  });

  const rawDataset = (params.dataset_id || "").trim();
  const rawUpper = rawDataset.toUpperCase();
  const rawLower = rawDataset.toLowerCase();
  const taskType = (params.task_type || "").trim().toLowerCase();
  const providerLower = (params.provider_id || "").trim().toLowerCase();
  const taskIdLower = (params.task_id || "").trim().toLowerCase();

  const isBurstDataset =
    rawUpper === "SLC-BURST" ||
    rawUpper === "S1-BURST" ||
    rawUpper.includes("SLC-BURST") ||
    taskType.includes("burst");
  let datasetLabel = "";
  if (
    providerLower === "sentinel1.orbit" ||
    taskType === "orbit" ||
    taskIdLower.endsWith("-orbit")
  ) {
    datasetLabel = t("downloads.row.preciseOrbitTitle");
  } else if (providerLower === "gacos.webform" || taskIdLower.startsWith("gacos-request-")) {
    datasetLabel = "GACOS 大气延迟申请";
  } else if (providerLower === "gacos.manual-result" || taskIdLower.startsWith("gacos-result-")) {
    datasetLabel = "GACOS 结果下载与导入";
  } else if (providerLower === "gacos.local-result" || taskIdLower.startsWith("gacos-import-")) {
    datasetLabel = "GACOS 本地结果导入";
  } else if (rawLower.includes("gacos")) {
    datasetLabel = "GACOS 大气延迟";
  } else if (
    isCanonicalDemDatasetId(rawDataset) ||
    providerLower === "compat.dem" ||
    providerLower.startsWith("dem.")
  ) {
    const canonicalDem = CANONICAL_DEM_DISPLAY_NAME_MAP[rawUpper];
    if (canonicalDem) {
      datasetLabel = canonicalDem;
    } else {
      const demKey = (rawDataset || providerLower).toLowerCase();
      if (demKey.includes("cop30")) {
        datasetLabel = "Copernicus DEM 30m (GLO-30)";
      } else if (demKey.includes("cop90")) {
        datasetLabel = "Copernicus DEM 90m (GLO-90)";
      } else {
        datasetLabel = t("shared.taskCardNaming.demLabel");
      }
    }
  } else if (
    rawLower.includes("swot") ||
    providerLower.includes("podaac") ||
    providerLower.includes("swot")
  ) {
    datasetLabel = "SWOT L2";
  } else if (rawUpper.includes("NISAR") || taskType.startsWith("nisar") || rawLower === "bhoonidhi_sband_products") {
    datasetLabel = "NISAR";
  } else if (isBurstDataset) {
    datasetLabel = "Sentinel-1";
  } else if (
    rawUpper.includes("SENTINEL-1") ||
    rawUpper.includes("S1") ||
    taskType.startsWith("sentinel1") ||
    providerLower === "asf.catalog" ||
    providerLower === "asf.sentinel1"
  ) {
    if (taskType === "sentinel1_slc") {
      datasetLabel = "Sentinel-1 SLC";
    } else if (taskType === "sentinel1_grd") {
      datasetLabel = "Sentinel-1 GRD";
    } else if (taskType === "sentinel1_raw") {
      datasetLabel = "Sentinel-1 RAW";
    } else if (taskType === "sentinel1_ocn") {
      datasetLabel = "Sentinel-1 OCN";
    } else {
      datasetLabel = "Sentinel-1";
    }
  } else if (rawUpper.includes("ALOS")) {
    datasetLabel = "ALOS PALSAR";
  } else if (rawLower === "optical.hls.l30.v2" || rawLower.includes("hls.l30")) {
    datasetLabel = "HLS L30";
  } else if (rawLower === "optical.hls.s30.v2" || rawLower.includes("hls.s30")) {
    datasetLabel = "HLS S30";
  } else if (rawLower === "optical.sentinel-2.l2a" || rawLower.includes("sentinel-2.l2a")) {
    datasetLabel = "Sentinel-2 L2A";
  } else if (rawLower === "optical.sentinel-2.l1c" || rawLower.includes("sentinel-2.l1c")) {
    datasetLabel = "Sentinel-2 L1C";
  } else if (rawLower === "optical.landsat.c2.l2" || rawLower.includes("landsat")) {
    datasetLabel = "Landsat C2 L2";
  } else {
    const fromHelper = sarTaskDatasetLabel({
      dataset_id: params.dataset_id,
      name: params.task_id,
    });
    datasetLabel = fromHelper && fromHelper !== "SAR" ? fromHelper : rawDataset || t("shared.taskCardNaming.sarImageryFallback");
  }

  const count = params.scene_count ?? params.selected_count ?? 1;
  const countSuffix =
    datasetLabel !== "NISAR" && !isBurstDataset && count > 1
      ? t("shared.taskCardNaming.productCountSuffix", { count })
      : "";

  const title = `${datasetLabel}${countSuffix}`;
  const subtitle = providerInfo.label && providerInfo.label !== "—" ? providerInfo.label : (params.provider_id || t("shared.taskCardNaming.sarDataSubtitleFallback"));

  return { title, subtitle };
}
