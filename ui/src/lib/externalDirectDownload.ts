import { getDataSourceFilterSpec } from "./dataSourceFilterContract.ts";
import { isSourceSearchOnly } from "../shell/api/sourceConditions.ts";
import type {
  Json,
  OpenGeodataDownloadBatchItemRequest,
  OpenGeodataQueryRequest,
  SubmitOpenGeodataDownloadBatchRequest,
} from "./bridge.ts";

export interface ExternalDirectBbox {
  west: number;
  south: number;
  east: number;
  north: number;
}

export interface ExternalDirectToolOptions {
  openGeodataSubProduct?: string;
  era5TimeMode?: string;
  era5UtcHour?: string;
  derivedSarTrack?: string;
  derivedSarFrame?: string;
  mpcS1RtcPlatform?: string;
  usgsMinMagnitude?: string;
  usgsMaxMagnitude?: string;
  usgsMaxDepthKm?: string;
  gemSlipType?: string;
  gemMinSlipRate?: string;
  gemFaultQuery?: string;
  usgsDeclassDownloadableOnly?: boolean;
  bhoonidhiEos04Orbit?: string;
  bhoonidhiEos04Polarization?: string;
  bhoonidhiEos04LookDirection?: string;
}

export interface ExternalDirectSceneHint {
  scene_id?: string;
  product_key?: string;
  title?: string;
  file_name?: string | null;
  acquisition_datetime?: string | null;
  size_bytes?: number | null;
  file_size_bytes?: number | null;
  file_size_remote?: number | null;
  native_metadata?: Record<string, unknown> | null;
}

export interface BuildOpenGeodataDownloadBatchParams {
  resourceId: string;
  dataset: string;
  targetIds: string[];
  outputRoot: string;
  aoi: ExternalDirectBbox;
  aoiGeometry?: Json | null;
  startDate: string;
  endDate: string;
  aoiLabel?: string;
  orbitDirection?: "all" | "ascending" | "descending";
  toolOptions?: ExternalDirectToolOptions;
  datasetAliases?: Record<string, string>;
  rawItemIds?: Record<string, string>;
  sceneLookup?: (itemId: string) => ExternalDirectSceneHint | undefined;
}

function sanitizeToken(raw?: string | null): string {
  return (raw || "")
    .replace(/\|/g, " ")
    .replace(/\r?\n/g, " ")
    .trim();
}

/**
 * Returns true when an open-geodata resource should submit as a single
 * non-blocking managed background download task via
 * `application_open_geodata_submit_download_batch` (creating 1 multi-scene
 * SQLite task with live progress/speed/pause/cancel) instead of blocking inside
 * per-scene `application_open_geodata_query` invokes.
 */
export function canUseExternalDirectBatch(
  resourceId: string,
  resourceToDatasetMap: Record<string, string>,
): boolean {
  if (!resourceId || !(resourceId in resourceToDatasetMap)) {
    return false;
  }
  // GEE catalog uses its own interactive quota confirmation + Cloud Suite pipeline.
  if (resourceId === "science.gee.catalog.v1") {
    return false;
  }
  if (isSourceSearchOnly(resourceId)) {
    return false;
  }
  return true;
}

function extractEstimatedBytes(scene?: ExternalDirectSceneHint): number {
  if (!scene) return 0;
  const candidates = [
    scene.size_bytes,
    scene.file_size_bytes,
    scene.file_size_remote,
    scene.native_metadata?.size_bytes,
    scene.native_metadata?.file_size_bytes,
    scene.native_metadata?.file_size_remote,
    scene.native_metadata?.estimated_bytes,
  ];
  for (const raw of candidates) {
    if (typeof raw === "number" && Number.isFinite(raw) && raw > 0) {
      return Math.round(raw);
    }
  }
  return 0;
}

function resolveDisplayName(itemId: string, scene?: ExternalDirectSceneHint): string {
  const title = typeof scene?.title === "string" ? scene.title.trim() : "";
  if (title) return title;
  const fileName = typeof scene?.file_name === "string" ? scene.file_name.trim() : "";
  if (fileName) return fileName;
  const metaName =
    typeof scene?.native_metadata?.title === "string"
      ? scene.native_metadata.title.trim()
      : typeof scene?.native_metadata?.file_name === "string"
        ? scene.native_metadata.file_name.trim()
        : typeof scene?.native_metadata?.name === "string"
          ? scene.native_metadata.name.trim()
          : "";
  if (metaName) return metaName;
  const sceneId = typeof scene?.scene_id === "string" ? scene.scene_id.trim() : "";
  return sceneId || itemId;
}

export function buildOpenGeodataDownloadBatchRequest(
  params: BuildOpenGeodataDownloadBatchParams,
): SubmitOpenGeodataDownloadBatchRequest {
  const {
    resourceId,
    dataset,
    targetIds,
    outputRoot,
    aoi,
    aoiGeometry,
    startDate,
    endDate,
    aoiLabel = "",
    orbitDirection = "all",
    toolOptions = {},
    datasetAliases,
    rawItemIds,
    sceneLookup,
  } = params;

  const actionSuffix = "download";
  const pickSub = (allowed: readonly string[], fallback: string) =>
    toolOptions.openGeodataSubProduct && allowed.includes(toolOptions.openGeodataSubProduct)
      ? toolOptions.openGeodataSubProduct
      : fallback;

  const openFilterSpec = getDataSourceFilterSpec(resourceId);
  let openStartDate = startDate;
  let openEndDate = endDate;
  if (openFilterSpec.timeMode === "year_range") {
    const [minY, maxY] = openFilterSpec.yearBounds ?? [1985, 2025];
    const rawStartY = Number((openStartDate || "").slice(0, 4));
    const rawEndY = Number((openEndDate || "").slice(0, 4));
    const clampedS =
      Number.isFinite(rawStartY) && rawStartY >= minY && rawStartY <= maxY
        ? rawStartY
        : Math.max(minY, maxY - 5);
    const clampedE =
      Number.isFinite(rawEndY) && rawEndY >= minY && rawEndY <= maxY
        ? Math.max(rawEndY, clampedS)
        : maxY;
    openStartDate = `${clampedS}-01-01`;
    openEndDate = `${Math.max(clampedS, clampedE)}-12-31`;
  }
  const queryDate: string | undefined = openEndDate || openStartDate || undefined;
  const singleObsDate: string = openEndDate || openStartDate || queryDate || "";
  const omitDates = openFilterSpec.timeMode === "none";
  const era5Sub = pickSub(["hourly_insar", "hourly_full", "daily_summary"], "hourly_insar");
  const era5SingleEpoch =
    resourceId === "atmospheric.era5.reanalysis.v1" &&
    (toolOptions.era5TimeMode || "single_epoch") === "single_epoch";
  const isSingleDatePayload = openFilterSpec.timeMode === "single_date" || era5SingleEpoch;

  let keyword = omitDates ? actionSuffix : `${openStartDate}..${openEndDate}|${actionSuffix}`;
  const orbitToken =
    orbitDirection === "ascending"
      ? "|ASCENDING"
      : orbitDirection === "descending"
        ? "|DESCENDING"
        : "";
  const cleanTrack =
    (openFilterSpec.supportsTrack ?? openFilterSpec.supportsTrackFrame)
      ? sanitizeToken(toolOptions.derivedSarTrack)
      : "";
  const cleanFrame =
    (openFilterSpec.supportsFrame ?? openFilterSpec.supportsTrackFrame)
      ? sanitizeToken(toolOptions.derivedSarFrame)
      : "";
  const trackSeg = cleanTrack ? `|track:${cleanTrack}` : "";
  const frameSeg = cleanFrame ? `|frame:${cleanFrame}` : "";

  if (resourceId === "science.esa.worldcover.v1") {
    keyword = `${pickSub(["v200", "v100"], "v200")}|${actionSuffix}`;
  } else if (resourceId === "science.jrc.gsw.v1") {
    keyword = `${pickSub(["occurrence", "change", "seasonality", "recurrence", "transitions", "extent"], "occurrence")}|${actionSuffix}`;
  } else if (resourceId === "science.alos.palsar-mosaic.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["HH", "HV", "linci", "mask"], "HH")}|${actionSuffix}`;
  } else if (resourceId === "science.modis.ndvi.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["250m_16_days_NDVI", "250m_16_days_EVI", "250m_16_days_VI_Quality"], "250m_16_days_NDVI")}|${actionSuffix}`;
  } else if (resourceId === "atmospheric.sentinel-5p.l2.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["no2", "ch4", "co", "so2", "o3", "aer_ai"], "no2")}|${actionSuffix}`;
  } else if (resourceId === "atmospheric.era5.reanalysis.v1") {
    const cleanHour = sanitizeToken(toolOptions.era5UtcHour || "10").padStart(2, "0");
    const era5HourSeg =
      era5SingleEpoch && era5Sub !== "daily_summary" ? `|utc_hour:${cleanHour}` : "";
    const era5DateSeg = era5SingleEpoch
      ? `${singleObsDate}..${singleObsDate}`
      : `${openStartDate}..${openEndDate}`;
    keyword = `${era5DateSeg}|${era5Sub}${era5HourSeg}|${actionSuffix}`;
  } else if (resourceId === "science.opera.disp-s1.v1") {
    const sub = pickSub(["DISP-S1", "CSLC-S1", "RTC-S1"], "DISP-S1");
    keyword = `${openStartDate}..${openEndDate}|${sub}${orbitToken}${trackSeg}${frameSeg}|${actionSuffix}`;
  } else if (resourceId === "science.opera.rtc-s1.v1") {
    const rtcLayer = pickSub(
      [
        "VV",
        "VH",
        "HH",
        "HV",
        "MASK",
        "STATIC_LOCAL_INCIDENCE",
        "STATIC_INCIDENCE",
        "STATIC_MASK",
        "STATIC_NLK",
        "STATIC_ANF_SIGMA0",
        "STATIC_ANF_BETA0",
      ],
      "VV",
    );
    const dateSeg = rtcLayer.startsWith("STATIC_") ? "" : `${openStartDate}..${openEndDate}|`;
    keyword = `${dateSeg}layer:${rtcLayer}${orbitToken}${trackSeg}${frameSeg}|${actionSuffix}`;
  } else if (resourceId === "science.mpc.sentinel-1-rtc.v1") {
    const rtcPol = pickSub(["VV", "VH", "HH", "HV"], "VV");
    const platSeg =
      toolOptions.mpcS1RtcPlatform && toolOptions.mpcS1RtcPlatform !== "ALL"
        ? `|platform:${toolOptions.mpcS1RtcPlatform}`
        : "";
    const mpcDateSeg =
      openStartDate || openEndDate ? `${openStartDate || ""}..${openEndDate || ""}|` : "";
    keyword = `${mpcDateSeg}pol:${rtcPol}${orbitToken}${trackSeg}${platSeg}|${actionSuffix}`;
  } else if (resourceId === "science.aria.s1-gunw.v1") {
    keyword = `${openStartDate}..${openEndDate}|GUNW${orbitToken}${trackSeg}${frameSeg}|${actionSuffix}`;
  } else if (resourceId === "science.comet.licsar.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["GEOCODED_UNW_COH", "UNW_GEOTIFF", "COH_GEOTIFF"], "GEOCODED_UNW_COH")}${orbitToken}${trackSeg}${frameSeg}|${actionSuffix}`;
  } else if (resourceId === "event.usgs.earthquake.v1") {
    const minMag = sanitizeToken(toolOptions.usgsMinMagnitude) || "4.5";
    const cleanMaxMag = sanitizeToken(toolOptions.usgsMaxMagnitude);
    const cleanMaxDepth = sanitizeToken(toolOptions.usgsMaxDepthKm);
    const maxMagSeg = cleanMaxMag ? `|maxmag:${cleanMaxMag}` : "";
    const maxDepthSeg = cleanMaxDepth ? `|maxdepth:${cleanMaxDepth}` : "";
    keyword = `${openStartDate}..${openEndDate}|minmag:${minMag}${maxMagSeg}${maxDepthSeg}|${actionSuffix}`;
  } else if (resourceId === "geodesy.ngl.gnss.v1") {
    const cleanAoi = sanitizeToken(aoiLabel);
    keyword = `${cleanAoi}|download`;
  } else if (resourceId === "geodesy.gem.active-faults.v1") {
    const slipSeg =
      toolOptions.gemSlipType && toolOptions.gemSlipType !== "ALL"
        ? `slip_type:${toolOptions.gemSlipType}`
        : "";
    const rateClean = sanitizeToken(toolOptions.gemMinSlipRate);
    const rateSeg = rateClean ? `min_slip_rate:${rateClean}` : "";
    const qClean = sanitizeToken(toolOptions.gemFaultQuery);
    const qSeg = qClean ? `q:${qClean}` : "";
    keyword = [slipSeg, rateSeg, qSeg, actionSuffix].filter(Boolean).join("|");
  } else if (resourceId === "ionospheric.igs.gim.v1") {
    keyword = `${singleObsDate}|${pickSub(["COD", "IGS", "JPL", "ESA"], "COD")}|${actionSuffix}`;
  } else if (resourceId === "orbit.nisar.oe.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["ALL", "POE", "MOE", "NOE", "FOE"], "ALL")}|${actionSuffix}`;
  } else if (resourceId === "orbit.copernicus.pod.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["ALL", "S2", "S3"], "ALL")}|${actionSuffix}`;
  } else if (resourceId === "science.nasa.black-marble.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["VNP46A3", "VNP46A4", "VNP46A2"], "VNP46A3")}|${actionSuffix}`;
  } else if (resourceId === "science.nasa.emit.l2a.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["EMITL2ARFL", "EMITL2BMIN"], "EMITL2ARFL")}|${actionSuffix}`;
  } else if (resourceId === "science.nasa.ecostress.l2t.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["ECO_L2T_LSTE", "ECO_L2T_LSTE_EMIS", "ECO_L3T_JET"], "ECO_L2T_LSTE")}|${actionSuffix}`;
  } else if (resourceId === "science.aws.sentinel-1-grd.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["vv", "vh", "hh", "hv"], "vv")}|${actionSuffix}`;
  } else if (resourceId === "science.noaa.aws-weather.v1") {
    keyword = `${openStartDate}..${openEndDate}|${pickSub(["gfs", "goes19", "goes18"], "gfs")}|${actionSuffix}`;
  } else if (resourceId === "science.overture.maps.v1") {
    keyword = `${pickSub(["buildings", "places", "transportation", "divisions", "addresses", "base"], "buildings")}|${actionSuffix}`;
  } else if (resourceId === "science.usgs.declass.v1") {
    const sub = pickSub(["ALL", "corona2", "declassii", "declassiii"], "ALL");
    const dlFilter = toolOptions.usgsDeclassDownloadableOnly ? "|downloadable_only" : "";
    keyword = `${openStartDate}..${openEndDate}|${sub}${dlFilter}|${actionSuffix}`;
  } else if (resourceId === "science.isro.eos04.mrs-l2b.v1") {
    const orbitSeg =
      toolOptions.bhoonidhiEos04Orbit && toolOptions.bhoonidhiEos04Orbit !== "ALL"
        ? `|orbit:${toolOptions.bhoonidhiEos04Orbit}`
        : "";
    const polSeg =
      toolOptions.bhoonidhiEos04Polarization && toolOptions.bhoonidhiEos04Polarization !== "ALL"
        ? `|pol:${toolOptions.bhoonidhiEos04Polarization}`
        : "";
    const lookSeg =
      toolOptions.bhoonidhiEos04LookDirection && toolOptions.bhoonidhiEos04LookDirection !== "ALL"
        ? `|look:${toolOptions.bhoonidhiEos04LookDirection}`
        : "";
    keyword = `${openStartDate}..${openEndDate}${orbitSeg}${polSeg}${lookSeg}|${actionSuffix}`;
  } else if (resourceId === "science.isro.resourcesat.liss4.v1") {
    const sub = pickSub(
      ["ALL", "ResourceSat-2A_LISS4-MX70_L2", "ResourceSat-2_LISS4-MX70_L2"],
      "ALL",
    );
    keyword = `${openStartDate}..${openEndDate}|${sub}|${actionSuffix}`;
  } else if (resourceId === "science.isro.irs1a.liss.v1") {
    const sub = pickSub(["ALL", "IRS-1A_LISS-2_L2", "IRS-1A_LISS-1_L2"], "ALL");
    keyword = `${openStartDate}..${openEndDate}|${sub}|${actionSuffix}`;
  } else if (resourceId === "science.isro.eos04.sm.v1") {
    keyword = `${openStartDate}..${openEndDate}|${actionSuffix}`;
  }

  const isAwsOpenGeodataDataset =
    dataset === "aws_sentinel1_grd" ||
    dataset === "noaa_aws_weather" ||
    dataset === "overture_maps";
  const usesCompositeRowIdentity =
    resourceId.startsWith("science.isro.") ||
    resourceId === "science.opera.rtc-s1.v1" ||
    resourceId === "science.mpc.sentinel-1-rtc.v1";
  const isExplicitToolNameDataset =
    isAwsOpenGeodataDataset || usesCompositeRowIdentity || dataset === "gem_active_faults";

  const bbox: [number, number, number, number] = [aoi.west, aoi.south, aoi.east, aoi.north];
  const centerLat = (aoi.south + aoi.north) / 2;
  const centerLng = (aoi.west + aoi.east) / 2;

  const items: OpenGeodataDownloadBatchItemRequest[] = targetIds.map((targetId) => {
    const scene = sceneLookup?.(targetId);
    const metaObj = scene?.native_metadata ?? undefined;

    let code: string | undefined;
    if (resourceId === "science.usgs.declass.v1" || usesCompositeRowIdentity) {
      const frozenAlias = datasetAliases?.[targetId];
      if (frozenAlias) {
        code = frozenAlias;
      } else {
        const alias = metaObj?.dataset_alias ?? metaObj?.layer ?? metaObj?.collection;
        if (typeof alias === "string" && alias.trim()) {
          code = alias.trim();
        }
      }
    }

    let osmTag = targetId;
    if (usesCompositeRowIdentity) {
      const frozenRawId = rawItemIds?.[targetId];
      if (frozenRawId) {
        osmTag = frozenRawId;
      } else {
        const rawId = metaObj?.id;
        if (typeof rawId === "string" && rawId.trim()) {
          osmTag = rawId.trim();
        } else {
          const sepIdx = targetId.indexOf("::");
          if (sepIdx > 0) {
            osmTag = targetId.slice(sepIdx + 2);
          }
        }
      }
    }

    const itemRequest: OpenGeodataQueryRequest = {
      dataset,
      bbox,
      aoi_geojson: aoiGeometry ?? undefined,
      lat: centerLat,
      lng: centerLng,
      date: omitDates
        ? undefined
        : isSingleDatePayload
          ? singleObsDate || undefined
          : queryDate,
      start_date: omitDates
        ? undefined
        : isSingleDatePayload
          ? singleObsDate || undefined
          : (openStartDate || undefined),
      end_date: omitDates
        ? undefined
        : isSingleDatePayload
          ? singleObsDate || undefined
          : (openEndDate || undefined),
      code,
      osm_tag: osmTag,
      keyword,
      tool_name: isExplicitToolNameDataset ? "download" : undefined,
      output_path: outputRoot,
    };

    const acq =
      typeof scene?.acquisition_datetime === "string" && scene.acquisition_datetime.trim()
        ? scene.acquisition_datetime.trim()
        : typeof metaObj?.datetime === "string" && metaObj.datetime.trim()
          ? metaObj.datetime.trim()
          : undefined;

    return {
      item_id: targetId,
      display_name: resolveDisplayName(targetId, scene),
      estimated_bytes: extractEstimatedBytes(scene),
      acquisition_datetime: acq ?? null,
      request: itemRequest,
    };
  });

  return {
    dataset,
    output_root: outputRoot,
    bbox,
    items,
  };
}
