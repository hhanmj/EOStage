import type { SnapshotItem } from "../../lib/generated/v3-contracts.ts";
import type { MessageKey } from "../../i18n/index.ts";
import catalogRegistryRaw from "../../lib/dataSourceCatalogRegistry.json" with { type: "json" };

export type TaskDomainClass =
  | "sar_imagery"
  | "optical_imagery"
  | "auxiliary_data"
  | "atmospheric_correction"
  | "thematic_product"
  | "basemap_tiles"
  | "other";

export interface TaskTaxonomyEntry {
  domain: TaskDomainClass;
  labelKey: MessageKey;
  catalogResourceId?: string;
  catalogCategory?: string;
}

export const DOMAIN_LABEL_KEYS: Readonly<Record<TaskDomainClass, MessageKey>> = {
  sar_imagery: "downloads.domain.sarImagery",
  optical_imagery: "downloads.domain.opticalImagery",
  auxiliary_data: "downloads.domain.auxiliaryData",
  atmospheric_correction: "downloads.domain.atmosphericCorrection",
  thematic_product: "downloads.domain.thematicProduct",
  basemap_tiles: "downloads.domain.basemapTiles",
  other: "downloads.domain.other",
};

/**
 * Per-resource domain overrides where a catalog tab groups a resource with
 * thematic products while Task Detail displays its dedicated download domain.
 */
const CATALOG_RESOURCE_DOMAIN_OVERRIDES: Readonly<Record<string, TaskDomainClass>> = {
  "auxiliary.xyz-tiles.v1": "basemap_tiles",
};

/**
 * Authoritative mapping from frozen `dataSourceCatalogRegistry.json` categories
 * to scientific task domains. Every catalog category must be explicitly mapped.
 */
export const CATALOG_CATEGORY_TO_DOMAIN: Readonly<Record<string, TaskDomainClass>> = {
  "primary-sar": "sar_imagery",
  "primary-optical": "optical_imagery",
  "primary-dem": "auxiliary_data",
  "auxiliary-orbit": "auxiliary_data",
  "auxiliary-geodesy": "auxiliary_data",
  "auxiliary-atmospheric": "atmospheric_correction",
  "primary-thematic": "thematic_product",
  "gee-catalog": "thematic_product",
};

interface CatalogRegistryRecord {
  name?: string;
  provider?: string;
  group?: string;
  category?: string;
}

const CATALOG_REGISTRY = catalogRegistryRaw as Readonly<Record<string, CatalogRegistryRecord>>;

/**
 * Runtime/SQLite task identifiers that map to canonical catalog resource IDs
 * when persisted tasks store legacy or provider-level IDs.
 */
const RUNTIME_ID_TO_CATALOG_RESOURCE: Readonly<Record<string, string>> = {
  "asf.catalog": "science.sentinel-1.standard.v1",
  "asf.sentinel1": "science.sentinel-1.standard.v1",
  "sentinel1": "science.sentinel-1.standard.v1",
  "sentinel-1": "science.sentinel-1.standard.v1",
  "slc-burst": "science.sentinel-1.slc-burst.v1",
  "sentinel1.orbit": "orbit.sentinel-1.poeorb.v1",
  "esa.sentinel1_orbit": "orbit.sentinel-1.poeorb.v1",
  "orbit.sentinel-1.poeorb.v1": "orbit.sentinel-1.poeorb.v1",
  "gacos.webform": "atmospheric.gacos.ztd.v1",
  "gacos.manual-result": "atmospheric.gacos.ztd.v1",
  "gacos.local-result": "atmospheric.gacos.ztd.v1",
  "gacos": "atmospheric.gacos.ztd.v1",
  "optical.sentinel-2.l2a": "science.sentinel-2.l2a.v1",
  "optical.sentinel-2.l1c": "science.sentinel-2.l1c.v1",
  "optical.landsat.c2.l2": "science.landsat.c2.l2.v1",
  "optical.hls.l30.v2": "science.hls.l30.v2",
  "optical.hls.s30.v2": "science.hls.s30.v2",
  "optical.sentinel-3.standard": "science.sentinel-3.standard.v1",
  "nisar_hdf5_subset": "science.nisar.l.rslc.provisional.v1",
  "bhoonidhi_sband_products": "science.nisar.s.ssar.rslc.v1",
  "open_dem_tiles": "dem.cop30.v1",
  "cop30": "dem.cop30.v1",
  "cop90": "dem.cop90.v1",
  "fabdem": "dem.fabdem.v1",
  "nasadem": "dem.nasadem.v1",
  "srtmgl1": "dem.srtm-gl1.v1",
  "srtm_gl1": "dem.srtm-gl1.v1",
  "srtm_gl1_ellipsoidal": "dem.srtm-gl1-ellipsoidal.v1",
  "srtmgl3": "dem.srtm-gl3.v1",
  "srtm_gl3": "dem.srtm-gl3.v1",
  "aw3d30": "dem.aw3d30.v1",
  "aw3d30_ellipsoidal": "dem.aw3d30-ellipsoidal.v1",
  "aster_gdem": "dem.aster-gdem.v3",
  "aster_gdem_v3": "dem.aster-gdem.v3",
  "astgtm": "dem.aster-gdem.v3",
  "nisar_dem": "dem.nisar-dem.v1",
  "opera_rtc_s1": "science.opera.rtc-s1.v1",
  "mpc_s1_rtc": "science.mpc.sentinel-1-rtc.v1",
  "era5": "atmospheric.era5.reanalysis.v1",
  "open_meteo": "atmospheric.era5.reanalysis.v1",
  "sentinel-5p": "atmospheric.sentinel-5p.l2.v1",
  "sentinel_5p": "atmospheric.sentinel-5p.l2.v1",
  "gem_active_faults": "geodesy.gem.active-faults.v1",
  "swot_l2_hydrology": "science.swot.l2-hr.hydrology.v1",
  "nasa.podaac.earthdata": "science.swot.l2-hr.hydrology.v1",
  "xyz_tiles": "auxiliary.xyz-tiles.v1",
  "open_geodata.xyz_tiles": "auxiliary.xyz-tiles.v1",
  "auxiliary.xyz-tiles.v1": "auxiliary.xyz-tiles.v1",
};

export interface TaskClassificationInput {
  category?: string | null;
  dataset?: string | null;
  provider?: string | null;
  source_provider_id?: string | null;
  name?: string | null;
  task_type?: string | null;
  auxiliary_kind?: string | null;
}

function lookupCatalogRecord(
  candidateId: string | null | undefined,
): { resourceId: string; record: CatalogRegistryRecord } | null {
  const raw = (candidateId || "").trim();
  if (!raw || raw === "—" || raw === "-" || raw === "--") return null;
  const lower = raw.toLowerCase();
  if (CATALOG_REGISTRY[lower]) {
    return { resourceId: lower, record: CATALOG_REGISTRY[lower] };
  }
  const mappedId = RUNTIME_ID_TO_CATALOG_RESOURCE[lower];
  if (mappedId && CATALOG_REGISTRY[mappedId]) {
    return { resourceId: mappedId, record: CATALOG_REGISTRY[mappedId] };
  }
  return null;
}

/**
 * Resolve a task's scientific domain using the frozen `dataSourceCatalogRegistry.json`
 * as the primary source of truth, with deterministic task-shape fallbacks for
 * persisted SQLite records.
 */
export function classifyTaskDomain(
  task: TaskClassificationInput | null | undefined,
): TaskTaxonomyEntry {
  if (!task) {
    return { domain: "other", labelKey: DOMAIN_LABEL_KEYS.other };
  }

  // 1. Primary lookup against frozen catalog registry.
  // When source_provider_id is the shared `asf.catalog` worker adapter, check explicit dataset first so
  // non-Sentinel-1 collections (e.g. SWOT L2 Hydrology) resolve to their true catalog domain.
  const lookupOrder =
    (task.source_provider_id || "").trim().toLowerCase() === "asf.catalog" &&
    lookupCatalogRecord(task.dataset)
      ? [task.dataset, task.source_provider_id, task.provider]
      : [task.source_provider_id, task.dataset, task.provider];
  for (const candidate of lookupOrder) {
    const match = lookupCatalogRecord(candidate);
    if (match) {
      const overrideDomain = CATALOG_RESOURCE_DOMAIN_OVERRIDES[match.resourceId];
      const domain =
        overrideDomain ??
        (match.record.category ? CATALOG_CATEGORY_TO_DOMAIN[match.record.category] : undefined);
      if (domain) {
        return {
          domain,
          labelKey: DOMAIN_LABEL_KEYS[domain],
          catalogResourceId: match.resourceId,
          catalogCategory: match.record.category,
        };
      }
    }
  }

  // 2. Deterministic task-shape fallbacks for legacy/synthetic records
  const category = (task.category || "").trim().toLowerCase();
  const dataset = (task.dataset || "").trim().toLowerCase();
  const provider = (task.provider || "").trim().toLowerCase();
  const sourceProvider = (task.source_provider_id || "").trim().toLowerCase();
  const taskType = (task.task_type || "").trim().toLowerCase();
  const name = (task.name || "").trim().toLowerCase();
  const auxKind = (task.auxiliary_kind || "").trim().toLowerCase();

  if (
    sourceProvider.includes("gacos") ||
    provider.includes("gacos") ||
    dataset.includes("gacos") ||
    name.includes("gacos") ||
    dataset.includes("era5") ||
    dataset.includes("sentinel-5p") ||
    dataset.includes("noaa_")
  ) {
    return { domain: "atmospheric_correction", labelKey: DOMAIN_LABEL_KEYS.atmospheric_correction };
  }

  if (
    category === "dem_convert" ||
    auxKind === "aux_poeorb" ||
    auxKind === "aux_resorb" ||
    taskType === "orbit" ||
    sourceProvider.startsWith("dem.") ||
    sourceProvider.includes("compat.dem") ||
    provider.includes("orbit") ||
    provider.includes("compat.dem") ||
    dataset.startsWith("dem.") ||
    dataset.includes("orbit") ||
    name.includes("精密轨道") ||
    name.includes("poeorb") ||
    name.includes("dem")
  ) {
    return { domain: "auxiliary_data", labelKey: DOMAIN_LABEL_KEYS.auxiliary_data };
  }

  if (
    dataset.startsWith("optical.") ||
    sourceProvider.startsWith("optical.") ||
    dataset.includes("sentinel-2") ||
    dataset.includes("sentinel-3") ||
    dataset.includes("landsat") ||
    dataset.includes("hls")
  ) {
    return { domain: "optical_imagery", labelKey: DOMAIN_LABEL_KEYS.optical_imagery };
  }

  if (
    taskType.startsWith("sentinel1") ||
    taskType.startsWith("nisar") ||
    sourceProvider.startsWith("sar.") ||
    provider.includes("compat.sar") ||
    dataset.includes("sentinel-1") ||
    dataset.includes("nisar") ||
    dataset.includes("alos")
  ) {
    return { domain: "sar_imagery", labelKey: DOMAIN_LABEL_KEYS.sar_imagery };
  }

  if (
    dataset === "xyz_tiles" ||
    sourceProvider === "open_geodata.xyz_tiles" ||
    sourceProvider === "auxiliary.xyz-tiles.v1"
  ) {
    return { domain: "basemap_tiles", labelKey: DOMAIN_LABEL_KEYS.basemap_tiles };
  }

  return { domain: "other", labelKey: DOMAIN_LABEL_KEYS.other };
}

/**
 * Extract compact, high-value scientific metadata badges from a SnapshotItem
 * for display in the delivered item list.
 */
export function extractItemMetadataBadges(
  item: Pick<SnapshotItem, "metadata" | "payload"> | null | undefined,
): string[] {
  if (!item) return [];
  const meta = (item.metadata ?? {}) as Record<string, unknown>;
  const payload = (item.payload ?? {}) as Record<string, unknown>;
  const badges: string[] = [];

  const pathNumber = meta.path_number ?? payload.pathNumber;
  const frameNumber = meta.frame_number ?? payload.frameNumber;
  if (typeof pathNumber === "number" && typeof frameNumber === "number") {
    badges.push(`Path ${pathNumber} / Frame ${frameNumber}`);
  } else if (typeof pathNumber === "number") {
    badges.push(`Path ${pathNumber}`);
  }

  const flightDir = meta.flight_direction ?? payload.flightDirection;
  if (typeof flightDir === "string" && flightDir.trim()) {
    badges.push(flightDir.trim().toUpperCase());
  }

  const orbitType = meta.orbit_type ?? payload.resolved_orbit_type;
  if (typeof orbitType === "string" && orbitType.trim()) {
    badges.push(orbitType.trim().toUpperCase());
  }

  const crs = meta.crs;
  if (typeof crs === "string" && crs.trim()) {
    badges.push(crs.trim());
  }

  const resolution = meta.resolution_m;
  if (typeof resolution === "number" && resolution > 0) {
    badges.push(`${resolution}m`);
  }

  const outputFormat = payload.output_format;
  if (typeof outputFormat === "string" && outputFormat.trim()) {
    badges.push(outputFormat.trim());
  }

  return badges;
}
