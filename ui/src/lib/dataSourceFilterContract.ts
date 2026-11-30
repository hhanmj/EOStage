/**
 * Declarative per-source spatial (`aoiMode`) and temporal (`timeMode`) filter contract.
 * Keeps ManualConditionsPanel, footer summaries, and backend open-geodata requests aligned
 * so static/non-temporal datasets never display or send bogus start/end date filters.
 */

export type SourceAoiMode = "required" | "optional" | "none";
export type SourceTimeMode = "range" | "discrete" | "none";

export interface DataSourceFilterContract {
  aoiMode: SourceAoiMode;
  timeMode: SourceTimeMode;
}

export const NON_TEMPORAL_RESOURCE_IDS: ReadonlySet<string> = new Set([
  "science.jrc.gsw.v1",
  "science.esa.worldcover.v1",
  "science.alos.palsar-mosaic.v1",
  "science.tum.eot20.v1",
  "science.gebco.bathymetry-2026.v1",
  "science.noaa.etopo-2022.v1",
  "science.overture.maps.v1",
  "geodesy.ngl.gnss.v1",
  "auxiliary.xyz-tiles.v1",
]);

export const NO_AOI_RESOURCE_IDS: ReadonlySet<string> = new Set([
  "orbit.nisar.oe.v1",
  "orbit.copernicus.pod.v1",
  "science.tum.eot20.v1",
  "ionospheric.igs.gim.v1",
]);

export const OPTIONAL_AOI_RESOURCE_IDS: ReadonlySet<string> = new Set([
  "atmospheric.era5.reanalysis.v1",
  "event.usgs.earthquake.v1",
  "science.overture.maps.v1",
  "geodesy.ngl.gnss.v1",
]);

export interface ResolveFilterContractOptions {
  isStaticGeeAsset?: boolean;
  orbitSubMode?: string;
}

export function resolveDataSourceFilterContract(
  resourceId: string,
  opts?: ResolveFilterContractOptions,
): DataSourceFilterContract {
  const id = (resourceId || "").trim();
  const isLocalOrbitScan =
    id === "orbit.sentinel-1.poeorb.v1" && opts?.orbitSubMode === "local";

  let aoiMode: SourceAoiMode = "required";
  if (isLocalOrbitScan || NO_AOI_RESOURCE_IDS.has(id)) {
    aoiMode = "none";
  } else if (OPTIONAL_AOI_RESOURCE_IDS.has(id)) {
    aoiMode = "optional";
  }

  let timeMode: SourceTimeMode = "range";
  if (
    NON_TEMPORAL_RESOURCE_IDS.has(id) ||
    id.startsWith("dem.") ||
    id === "COP30" ||
    id === "COP90" ||
    id === "AW3D30" ||
    id === "SRTMGL1" ||
    opts?.isStaticGeeAsset === true ||
    isLocalOrbitScan
  ) {
    timeMode = "none";
  } else if (id === "atmospheric.gacos.ztd.v1") {
    timeMode = "discrete";
  }

  return { aoiMode, timeMode };
}

export function sourceUsesTimeRange(
  resourceId: string,
  opts?: ResolveFilterContractOptions,
): boolean {
  return resolveDataSourceFilterContract(resourceId, opts).timeMode === "range";
}
