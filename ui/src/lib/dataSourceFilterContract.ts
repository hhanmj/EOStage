export type AoiFilterMode = "required" | "optional" | "none";

export type TimeFilterMode =
  | "range"
  | "single_date"
  | "date_or_utc_hour"
  | "year_range"
  | "discrete_dates"
  | "none";

export interface DataSourceFilterSpec {
  aoiMode: AoiFilterMode;
  timeMode: TimeFilterMode;
  yearBounds?: readonly [number, number];
  supportsTrack?: boolean;
  supportsFrame?: boolean;
  supportsTrackFrame?: boolean;
  supportsLicsarProductType?: boolean;
  supportsEarthquakeRange?: boolean;
  /** SWOT L2 HR Hydrology domain-specific filters (subproduct/subtype). */
  supportsSwotSubproduct?: boolean;
  /** SWOT L2 HR Hydrology orbital filters (cycle 1-999, pass 1-584). */
  supportsSwotCyclePass?: boolean;
  /** SWOT L2 HR Hydrology continent pass-region filter. */
  supportsSwotContinent?: boolean;
  unregistered?: boolean;
}

export function normalizePlatformSelection(
  selected: readonly string[] | null | undefined,
  available: readonly string[],
): string[] {
  if (available.length === 0) return [];
  const selectedSet = new Set((selected ?? []).map((value) => value.trim().toLowerCase()));
  const normalized = available.filter((value) =>
    selectedSet.has(value.trim().toLowerCase()),
  );
  return normalized.length === available.length ? [] : normalized;
}

/** Empty platform selection means "all platforms" at the API boundary. */
export function selectedPlatforms(
  selected: readonly string[] | null | undefined,
  available: readonly string[],
): string[] {
  if (available.length === 0) return [];
  const explicit = normalizePlatformSelection(selected, available);
  return explicit.length > 0 ? explicit : [...available];
}

/**
 * Toggle one platform without ever producing an empty explicit restriction.
 * Selecting the complete set normalizes back to the unrestricted API value.
 */
export function togglePlatformSelection(
  selected: readonly string[] | null | undefined,
  available: readonly string[],
  platform: string,
): string[] {
  if (available.length <= 1 || !available.includes(platform)) {
    return normalizePlatformSelection(selected, available);
  }
  const current = selectedPlatforms(selected, available);
  if (!current.includes(platform)) {
    return normalizePlatformSelection([...current, platform], available);
  }
  const next = current.filter((value) => value !== platform);
  return next.length > 0 ? next : [];
}

export interface DataSourceFilterContext {
  isStaticGeeAsset?: boolean;
  orbitSubMode?: "current" | "local";
}

const TEMPORAL_RANGE_AOI_SPEC: DataSourceFilterSpec = {
  aoiMode: "required",
  timeMode: "range",
};

const STATIC_AOI_SPEC: DataSourceFilterSpec = {
  aoiMode: "required",
  timeMode: "none",
};

const SWOT_L2_HR_SPEC: DataSourceFilterSpec = {
  aoiMode: "required",
  timeMode: "range",
  supportsTrack: false,
  supportsSwotSubproduct: true,
  supportsSwotCyclePass: true,
  supportsSwotContinent: true,
};

const GLOBAL_RANGE_SPEC: DataSourceFilterSpec = {
  aoiMode: "none",
  timeMode: "range",
};

const TRACK_FRAME_RANGE_SPEC: DataSourceFilterSpec = {
  aoiMode: "required",
  timeMode: "range",
  supportsTrack: true,
  supportsFrame: true,
  supportsTrackFrame: true,
};

const LICSAR_RANGE_SPEC: DataSourceFilterSpec = {
  aoiMode: "required",
  timeMode: "range",
  supportsTrack: true,
  supportsFrame: true,
  supportsTrackFrame: true,
  supportsLicsarProductType: true,
};

/**
 * 显式数据源三维筛选注册表（AOI / 时间维度 / 专域高级筛选）：
 * 所有现有与未来接入的数据源必须在此显式注册空间与时间粒度，
 * 严禁未知数据源静默回退到起止日历范围，未注册数据源按 fail-closed 禁用时间筛选。
 */
export const DATA_SOURCE_FILTER_REGISTRY: Readonly<Record<string, DataSourceFilterSpec>> = {
  // 大气 / 电离层 / 海洋潮汐
  "atmospheric.era5.reanalysis.v1": {
    aoiMode: "required",
    timeMode: "date_or_utc_hour",
  },
  "atmospheric.gacos.ztd.v1": {
    aoiMode: "required",
    timeMode: "discrete_dates",
  },
  "atmospheric.sentinel-5p.l2.v1": TEMPORAL_RANGE_AOI_SPEC,
  "ionospheric.igs.gim.v1": {
    aoiMode: "none",
    timeMode: "single_date",
  },
  "science.tum.eot20.v1": {
    aoiMode: "none",
    timeMode: "none",
  },
  "science.usgs.declass.v1": TEMPORAL_RANGE_AOI_SPEC,

  // 静态高程、底图与专题基准
  "auxiliary.xyz-tiles.v1": STATIC_AOI_SPEC,
  "dem.aster-gdem.v3": STATIC_AOI_SPEC,
  "dem.aw3d30-ellipsoidal.v1": STATIC_AOI_SPEC,
  "dem.aw3d30.v1": STATIC_AOI_SPEC,
  "dem.cop30.v1": STATIC_AOI_SPEC,
  "dem.cop90.v1": STATIC_AOI_SPEC,
  "dem.fabdem.v1": STATIC_AOI_SPEC,
  "dem.gem15-dsm.v1": STATIC_AOI_SPEC,
  "dem.gem15-dtm.v1": STATIC_AOI_SPEC,
  "dem.nasadem.v1": STATIC_AOI_SPEC,
  "dem.nisar-dem.v1": STATIC_AOI_SPEC,
  "dem.srtm-gl1-ellipsoidal.v1": STATIC_AOI_SPEC,
  "dem.srtm-gl1.v1": STATIC_AOI_SPEC,
  "dem.srtm-gl3.v1": STATIC_AOI_SPEC,
  "dem.user-local.v1": STATIC_AOI_SPEC,
  "geodesy.ngl.gnss.v1": STATIC_AOI_SPEC,
  "geodesy.gem.active-faults.v1": STATIC_AOI_SPEC,
  "science.esa.worldcover.v1": STATIC_AOI_SPEC,
  "science.gebco.bathymetry-2026.v1": STATIC_AOI_SPEC,
  "science.jrc.gsw.v1": STATIC_AOI_SPEC,
  "science.noaa.etopo-2022.v1": STATIC_AOI_SPEC,
  "science.overture.maps.v1": STATIC_AOI_SPEC,

  // 精密轨道
  "orbit.copernicus.pod.v1": GLOBAL_RANGE_SPEC,
  "orbit.nisar.oe.v1": GLOBAL_RANGE_SPEC,
  "orbit.sentinel-1.poeorb.v1": TEMPORAL_RANGE_AOI_SPEC,
  "orbit.sentinel1.poeorb.v1": TEMPORAL_RANGE_AOI_SPEC,

  // 地震事件与年度分类
  "event.usgs.earthquake.v1": {
    aoiMode: "required",
    timeMode: "range",
    supportsEarthquakeRange: true,
  },
  "science.whu.clcd.v1": {
    aoiMode: "required",
    timeMode: "year_range",
    yearBounds: [1985, 2025],
  },

  // 衍生干涉与 RTC 产品（Track / Frame 高级筛选；ARIA S1-GUNW 与 MPC Sentinel-1 RTC 仅支持 Track）
  "science.aria.s1-gunw.v1": {
    aoiMode: "required",
    timeMode: "range",
    supportsTrack: true,
    supportsFrame: false,
    supportsTrackFrame: false,
  },
  "science.mpc.sentinel-1-rtc.v1": {
    aoiMode: "required",
    timeMode: "range",
    supportsTrack: true,
    supportsFrame: false,
    supportsTrackFrame: false,
  },
  "science.comet.licsar.v1": LICSAR_RANGE_SPEC,
  "science.opera.disp-s1.v1": TRACK_FRAME_RANGE_SPEC,
  "science.opera.rtc-s1.v1": TRACK_FRAME_RANGE_SPEC,

  // GEE 云端目录与专线
  "science.gee.catalog.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.gee.dem-glo30.v1": STATIC_AOI_SPEC,
  "science.gee.dynamic-world.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.gee.era5-land.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.gee.gem-15.v1": STATIC_AOI_SPEC,
  "science.gee.gsw.v1": STATIC_AOI_SPEC,
  "science.gee.landsat8.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.gee.landsat9.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.gee.modis-ndvi.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.gee.nasadem.v1": STATIC_AOI_SPEC,
  "science.gee.s1-grd.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.gee.s2-sr.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.gee.s5p-no2.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.gee.worldcover.v1": STATIC_AOI_SPEC,

  // SAR / 光学 / 科学目录及内部别名
  "optical.hls.l30.v2": TEMPORAL_RANGE_AOI_SPEC,
  "optical.hls.s30.v2": TEMPORAL_RANGE_AOI_SPEC,
  "sar.alos-2.palsar-2.scansar.l1.1.v1": TEMPORAL_RANGE_AOI_SPEC,
  "sar.nisar.l.rslc.provisional.v1": TEMPORAL_RANGE_AOI_SPEC,
  "sar.nisar.l.rslc.validated.v1": TEMPORAL_RANGE_AOI_SPEC,
  "sar.nisar.s.rslc.provisional.v1": TEMPORAL_RANGE_AOI_SPEC,
  "sar.nisar.s.ssar.rslc.v1": TEMPORAL_RANGE_AOI_SPEC,
  "sar.provider-browse.v1": TEMPORAL_RANGE_AOI_SPEC,
  "sar.provider-thumbnail.v1": TEMPORAL_RANGE_AOI_SPEC,
  "sar.sentinel-1.slc.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.alos-2.palsar-2.scansar-l1.1.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.alos.palsar-mosaic.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.alos.palsar.l1.0-1.5.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.alos.palsar.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.aws.sentinel-1-grd.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.dlr.enmap.l2a.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.isro.eos04.mrs-l2b.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.isro.eos04.sm.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.isro.irs1a.liss.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.isro.resourcesat.liss4.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.envisat.asar.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.envisat.reserved.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.ers-1-2.sar.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.hls.l30.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.hls.l30.v2": TEMPORAL_RANGE_AOI_SPEC,
  "science.hls.s30.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.hls.s30.v2": TEMPORAL_RANGE_AOI_SPEC,
  "science.jers-1.sar.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.landsat.c2-l2.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.modis.ndvi.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.nasa.black-marble.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.nasa.ecostress.l2t.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.nasa.emit.l2a.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.nisar.l.rslc.provisional.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.nisar.l.rslc.validated.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.nisar.s.ssar.rslc.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.noaa.aws-weather.v1": {
    aoiMode: "optional",
    timeMode: "range",
  },
  "science.radarsat-1.sar.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.seasat.sar.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.sentinel-1.slc-burst.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.sentinel-1.standard.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.sentinel-2.l1c.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.sentinel-2.l2a.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.sentinel-3.standard.v1": TEMPORAL_RANGE_AOI_SPEC,
  "science.swot.l2-hr.hydrology.v1": SWOT_L2_HR_SPEC,
  swot_l2_hydrology: SWOT_L2_HR_SPEC,
  "search.optical.hls.l30.v2": TEMPORAL_RANGE_AOI_SPEC,
  "search.optical.hls.s30.v2": TEMPORAL_RANGE_AOI_SPEC,
  "search.optical.landsat.c2-l2.v1": TEMPORAL_RANGE_AOI_SPEC,
  "search.optical.sentinel-2.l1c.v1": TEMPORAL_RANGE_AOI_SPEC,
  "search.optical.sentinel-2.l2a.v1": TEMPORAL_RANGE_AOI_SPEC,
  "search.optical.sentinel-3.v1": TEMPORAL_RANGE_AOI_SPEC,
};

/**
 * 声明式数据源三维筛选契约（AOI / 时间维度 / 专域高级筛选）：
 * 先校验上下文覆写，再从显式注册表查表，未知数据源强制 fail-closed。
 */
export function getDataSourceFilterSpec(
  resourceId: string,
  ctx: DataSourceFilterContext = {},
): DataSourceFilterSpec {
  const id = (resourceId || "").trim();

  if (!id || !Object.prototype.hasOwnProperty.call(DATA_SOURCE_FILTER_REGISTRY, id)) {
    if (
      id.startsWith("science.nisar.l.") &&
      Object.prototype.hasOwnProperty.call(
        DATA_SOURCE_FILTER_REGISTRY,
        "science.nisar.l.rslc.provisional.v1",
      )
    ) {
      return { ...DATA_SOURCE_FILTER_REGISTRY["science.nisar.l.rslc.provisional.v1"] };
    }
    return {
      aoiMode: "required",
      timeMode: "none",
      unregistered: true,
    };
  }

  if (
    (id === "orbit.sentinel-1.poeorb.v1" || id === "orbit.sentinel1.poeorb.v1") &&
    ctx.orbitSubMode === "local"
  ) {
    return {
      aoiMode: "none",
      timeMode: "none",
    };
  }

  if (id.startsWith("science.gee.") && ctx.isStaticGeeAsset) {
    return {
      aoiMode: "required",
      timeMode: "none",
    };
  }

  return { ...DATA_SOURCE_FILTER_REGISTRY[id] };
}

export function buildEra5HourOptions(): { value: string; label: string }[] {
  const out: { value: string; label: string }[] = [];
  for (let h = 0; h < 24; h += 1) {
    const hh = String(h).padStart(2, "0");
    out.push({ value: hh, label: `${hh}:00 UTC` });
  }
  return out;
}

export function buildYearBoundOptions(minYear: number, maxYear: number): { value: string; label: string }[] {
  const out: { value: string; label: string }[] = [];
  for (let y = maxYear; y >= minYear; y -= 1) {
    const s = String(y);
    out.push({ value: s, label: s });
  }
  return out;
}
