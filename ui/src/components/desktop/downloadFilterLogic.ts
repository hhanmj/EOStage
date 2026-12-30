import { isOrbitTaskRecord } from "../../shell/api/orbitTask.ts";
import { t } from "../../i18n/index.ts";
import { humanXyzSourceLabel, inferHumanXyzProviderFromTitle } from "../../lib/xyzTileSubmitPlanner.ts";
import { classifyTaskDomain } from "./taskTaxonomy.ts";
import type {
  TaskCardSummaryStitchOutcome,
  TaskCardSummaryV1,
  TaskCardSummaryValueList,
} from "../../lib/generated/v3-contracts.ts";
import type { TaskLifecycleStatus, TaskSceneItem } from "../../shell/api/types.ts";

export type NisarRadarBand = "L-Band" | "S-Band";
export type NisarProductLevel =
  | "RSLC"
  | "GSLC"
  | "GCOV"
  | "GUNW"
  | "GOFF"
  | "RIFG"
  | "RUNW"
  | "ROFF"
  | "SME2";

export interface NisarTaskHierarchyMeta {
  band: NisarRadarBand | null;
  bands: readonly NisarRadarBand[];
  productType: NisarProductLevel | null;
  productTypes: readonly NisarProductLevel[];
  attributeLabel: string | null;
  isSubset: boolean;
}

export interface NisarHierarchyItemInput {
  item_id?: string | null;
  scene_id?: string | null;
  display_name?: string | null;
  destination?: string | null;
  metadata?: Record<string, unknown> | null;
  payload?: Record<string, unknown> | null;
}

export interface NisarTaskClassificationInput {
  category?: string | null;
  dataset?: string | null;
  provider?: string | null;
  source_provider_id?: string | null;
  data_channel?: string | null;
  name?: string | null;
  task_type?: string | null;
  auxiliary_kind?: string | null;
  batch_id?: string | null;
  items_count?: number | null;
  items_unit?: string | null;
  frozen_search_params?: object | null;
  card_summary?: TaskCardSummaryV1 | null;
  scene_ids?: readonly string[] | null;
  scene_items?: readonly NisarHierarchyItemInput[] | null;
  items?: readonly NisarHierarchyItemInput[] | null;
}

const NISAR_PRODUCT_LEVELS: ReadonlySet<string> = new Set([
  "RSLC",
  "GSLC",
  "GCOV",
  "GUNW",
  "GOFF",
  "RIFG",
  "RUNW",
  "ROFF",
  "SME2",
]);

function isDemOrNonRadarNisarExclusion(
  task: Pick<
    NisarTaskClassificationInput,
    "category" | "dataset" | "provider" | "source_provider_id" | "name"
  >,
): boolean {
  if (task.category === "dem_convert") return true;
  const dataset = (task.dataset || "").trim().toLowerCase();
  const provider = (task.provider || "").trim().toLowerCase();
  const sourceProvider = (task.source_provider_id || "").trim().toLowerCase();
  const name = (task.name || "").trim().toLowerCase();
  return (
    dataset.startsWith("dem.") ||
    sourceProvider.startsWith("dem.") ||
    provider.includes("compat.dem") ||
    sourceProvider.includes("compat.dem") ||
    dataset === "nisar_dem" ||
    dataset.includes("nisar-dem") ||
    provider === "nisar_dem_asf" ||
    name.includes("nisar_dem") ||
    name.includes("copernicus dem")
  );
}

const NISAR_BAND_ORDER: readonly NisarRadarBand[] = ["L-Band", "S-Band"];
const NISAR_PRODUCT_LEVEL_ORDER: readonly NisarProductLevel[] = [
  "RSLC",
  "GSLC",
  "GCOV",
  "GUNW",
  "GOFF",
  "RIFG",
  "RUNW",
  "ROFF",
  "SME2",
];

function hasExplicitNisarToken(raw: string): boolean {
  const value = raw.trim();
  if (!value) return false;
  return (
    /(?:^|[^a-z0-9])nisar(?:[^a-z0-9]|$)/i.test(value) ||
    /nisar(?:[._-]?(?:s|l)(?:band)?|_hdf5_subset|_products|_asf_cmr|_subset|_complete|_dem)/i.test(
      value,
    )
  );
}

function isNisarSubsetTaskIndicators(
  task: Pick<
    NisarTaskClassificationInput,
    "task_type" | "dataset" | "provider" | "source_provider_id" | "name"
  >,
  items: readonly NisarHierarchyItemInput[],
): boolean {
  const taskType = (task.task_type || "").trim().toLowerCase();
  if (taskType === "nisar_complete") {
    return false;
  }
  const dsLower = (task.dataset || "").trim().toLowerCase();
  const spLower = (task.source_provider_id || "").trim().toLowerCase();
  const provLower = (task.provider || "").trim().toLowerCase();
  const nameRaw = (task.name || "").trim();
  if (
    taskType === "nisar_subset" ||
    taskType === "remote_derived_subset_v2" ||
    dsLower.includes("nisar_hdf5_subset") ||
    spLower.includes("nisar_hdf5_subset") ||
    provLower.includes("nisar_subset")
  ) {
    return true;
  }
  if (/字节区间裁剪|range\s*subset|http\s*range|バイト範囲切り出し|aoi\s*子集/i.test(nameRaw)) {
    return true;
  }
  return items.some((item) => {
    const meta = item.metadata;
    if (!meta || typeof meta !== "object") return false;
    return (
      meta.subset_execution_mode === "http_range" ||
      meta.nisar_subset_transfer_mode === "remote_range" ||
      Boolean(meta.nisar_subset_prepared_intent_v2_envelope) ||
      Array.isArray(meta.subset_frequencies) ||
      Array.isArray(meta.subset_datasets)
    );
  });
}

const NON_NISAR_PLATFORM_TOKEN_RE =
  /(?:^|[^a-z0-9])(sentinel[-_\s]?[1235]p?|s1[abc]|alos[-_\s]?[12]?|palsar|landsat|hls|modis|viirs|copernicus[-_\s]?dem|cop[-_\s]?dem|cop30|srtm|nasadem|ecostress|emit|enmap|opera|swot|eos[-_\s]?04|resourcesat|irs[-_\s]?1a|black[-_\s]?marble|worldcover|jrc[-_\s]?gsw|whu[-_\s]?clcd|tum[-_\s]?eot20|era5|gacos|noaa)(?:[^a-z0-9]|$)/i;

/**
 * 判断任务是否属于 NISAR 雷达影像任务（排除 NISAR_DEM 高程任务与明确的非 NISAR 卫星平台如 S1A/S1B/Sentinel-1）。
 * 优先检查结构化平台/数据集/景名，避免自由填写的任务名称（如 `"NISAR comparison"`）掩盖真实的 Sentinel-1 来源。
 */
export function isNisarRadarTask(
  task: NisarTaskClassificationInput | null | undefined,
): boolean {
  if (!task) return false;
  if (isDemOrNonRadarNisarExclusion(task)) return false;
  const dataset = (task.dataset || "").trim().toLowerCase();
  const provider = (task.provider || "").trim().toLowerCase();
  const sourceProvider = (task.source_provider_id || "").trim().toLowerCase();
  const taskType = (task.task_type || "").trim().toLowerCase();
  const name = (task.name || "").trim().toLowerCase();

  const hasAuthoritativeNisarSource =
    taskType.startsWith("nisar") ||
    dataset === "bhoonidhi_sband_products" ||
    sourceProvider === "open_geodata.bhoonidhi_sband_products" ||
    hasExplicitNisarToken(dataset) ||
    hasExplicitNisarToken(sourceProvider);

  if (hasAuthoritativeNisarSource) {
    return true;
  }

  const hasExplicitNonNisarSourceOrPlatform =
    taskType.startsWith("sentinel") ||
    taskType.startsWith("landsat") ||
    taskType.startsWith("alos") ||
    taskType.startsWith("gacos") ||
    NON_NISAR_PLATFORM_TOKEN_RE.test(dataset) ||
    NON_NISAR_PLATFORM_TOKEN_RE.test(sourceProvider) ||
    NON_NISAR_PLATFORM_TOKEN_RE.test(provider) ||
    NON_NISAR_PLATFORM_TOKEN_RE.test(taskType) ||
    /^s1[abc](?:_|$)/i.test(dataset) ||
    /^s1[abc](?:_|$)/i.test(provider) ||
    /^s1[abc](?:_|$)/i.test(taskType) ||
    /^s1[abc]_/i.test(name) ||
    (task.scene_ids ?? []).some((id) => {
      const trimmed = (id || "").trim();
      return (
        !/^nisar_/i.test(trimmed) &&
        (/^s1[abc]_/i.test(trimmed) ||
          (!hasExplicitNisarToken(trimmed) && NON_NISAR_PLATFORM_TOKEN_RE.test(trimmed)))
      );
    });

  if (hasExplicitNonNisarSourceOrPlatform) {
    return false;
  }

  return hasExplicitNisarToken(provider) || hasExplicitNisarToken(name);
}

function detectNisarBandInText(
  raw: string | null | undefined,
  allowProviderHint = false,
): NisarRadarBand | null {
  const value = (raw || "").trim();
  if (!value) return null;
  const granuleMatch = /^NISAR_([LS])[0-9]_[A-Z0-9]{2}_/i.exec(value) ?? /(?:^|[^A-Z0-9])NISAR_([LS])[0-9]_[A-Z0-9]{2}_/i.exec(value);
  if (granuleMatch) {
    return granuleMatch[1]!.toUpperCase() === "S" ? "S-Band" : "L-Band";
  }
  const sciencePathMatch = /\/science\/(LSAR|SSAR)(?:\/|$)/i.exec(value);
  if (sciencePathMatch) {
    return sciencePathMatch[1]!.toUpperCase() === "SSAR" ? "S-Band" : "L-Band";
  }
  const explicitS = /nisar\.s\.|\bssar\b|\bs-?band\b|nisar[._-]?sband|\bnisar[._\s]+s\b|s波段|bhoonidhi_sband/i.test(value);
  const explicitL = /nisar\.l\.|\blsar\b|\bl-?band\b|nisar[._-]?lband|\bnisar[._\s]+l\b|l波段/i.test(value);
  if (explicitS && !explicitL) return "S-Band";
  if (explicitL && !explicitS) return "L-Band";
  if (allowProviderHint) {
    const lower = value.toLowerCase();
    const isBhoonidhi = lower.includes("bhoonidhi") || lower.includes("isro");
    const isAsf = lower.includes("asf") || lower.includes("earthdata");
    if (isBhoonidhi && !isAsf) return "S-Band";
    if (isAsf && !isBhoonidhi) return "L-Band";
  }
  return null;
}

function detectNisarProductTypeInText(
  raw: string | null | undefined,
): NisarProductLevel | null {
  const value = (raw || "").trim();
  if (!value) return null;
  const granuleMatch =
    /(?:^|[^A-Z0-9])NISAR_[LS][0-9]_[A-Z0-9]{2}_(RSLC|GSLC|GCOV|GUNW|GOFF|RIFG|RUNW|ROFF|SME2)(?:_|$)/i.exec(
      value,
    );
  if (granuleMatch) {
    return granuleMatch[1]!.toUpperCase() as NisarProductLevel;
  }
  const sciencePathMatch =
    /\/science\/[LS]SAR\/(RSLC|GSLC|GCOV|GUNW|GOFF|RIFG|RUNW|ROFF|SME2)(?:\/|$)/i.exec(
      value,
    );
  if (sciencePathMatch) {
    return sciencePathMatch[1]!.toUpperCase() as NisarProductLevel;
  }
  const tokenMatch =
    /(?:^|[^A-Z0-9])(RSLC|GSLC|GCOV|GUNW|GOFF|RIFG|RUNW|ROFF|SME2)(?:[^A-Z0-9]|$)/i.exec(
      value,
    );
  if (tokenMatch) {
    const upper = tokenMatch[1]!.toUpperCase();
    if (NISAR_PRODUCT_LEVELS.has(upper)) {
      return upper as NisarProductLevel;
    }
  }
  return null;
}

function collectSingleUnique<T>(values: Iterable<T | null | undefined>): T | null {
  const set = new Set<T>();
  for (const val of values) {
    if (val !== null && val !== undefined) set.add(val);
  }
  return set.size === 1 ? [...set][0]! : null;
}

function summarizeNisarItemList(items: readonly NisarHierarchyItemInput[]) {
  const bands = new Set<NisarRadarBand>();
  const levels = new Set<NisarProductLevel>();
  let bandDecodedCount = 0;
  let levelDecodedCount = 0;

  for (const item of items) {
    const meta = (item.metadata ?? null) as Record<string, unknown> | null;
    const rawBand =
      (typeof meta?.band === "string" ? meta.band : null) ??
      (typeof meta?.radar_band === "string" ? meta.radar_band : null);
    let itemBand: NisarRadarBand | null = null;
    if (rawBand) {
      const upper = rawBand.trim().toUpperCase();
      if (upper === "S" || upper === "S-BAND" || upper === "SSAR") itemBand = "S-Band";
      else if (upper === "L" || upper === "L-BAND" || upper === "LSAR") itemBand = "L-Band";
    }
    const textBandCandidates: Array<string | null | undefined> = [
      typeof meta?.provider_product_id === "string" ? meta.provider_product_id : null,
      item.display_name,
      item.scene_id,
      item.item_id,
      item.destination,
      typeof meta?.logical_dataset === "string" ? meta.logical_dataset : null,
      typeof meta?.dataset === "string" ? meta.dataset : null,
      ...(Array.isArray(meta?.subset_datasets)
        ? (meta.subset_datasets as unknown[]).filter((v): v is string => typeof v === "string")
        : []),
    ];
    if (!itemBand) {
      itemBand = collectSingleUnique(textBandCandidates.map((c) => detectNisarBandInText(c, false)));
    }
    if (itemBand) {
      bands.add(itemBand);
      bandDecodedCount += 1;
    }

    const explicitLevel = [meta?.processing_level, meta?.product_level, meta?.product_type]
      .filter((v): v is string => typeof v === "string")
      .map((v) => v.trim().toUpperCase())
      .find((v) => NISAR_PRODUCT_LEVELS.has(v)) as NisarProductLevel | undefined;

    const itemLevel =
      explicitLevel ??
      collectSingleUnique(textBandCandidates.map((c) => detectNisarProductTypeInText(c)));
    if (itemLevel) {
      levels.add(itemLevel);
      levelDecodedCount += 1;
    }
  }

  return {
    count: items.length,
    bands,
    levels,
    bandDecodedCount,
    levelDecodedCount,
  };
}

/**
 * 解析 NISAR 任务的对称子属性层级（波段 L-Band/S-Band、产品级别 RSLC..ROFF 与裁剪标识）。
 * 分别独立评估每个条目来源的完整可解码覆盖率（防止重叠 `extraItems` 与 `scene_items` 双重计数），并兼容显式元数据与遗留持久化标题。
 */
export function nisarTaskHierarchyMeta(
  task: NisarTaskClassificationInput | null | undefined,
  extraItems?: NisarHierarchyItemInput | readonly NisarHierarchyItemInput[] | null,
  options?: { loadedCount?: number | null; totalCount?: number | null },
): NisarTaskHierarchyMeta | null {
  if (!isNisarRadarTask(task)) return null;
  const safeTask = task!;
  if (safeTask.card_summary) {
    const cs = safeTask.card_summary;
    const isSubset =
      cs.is_nisar_subset ||
      isNisarSubsetTaskIndicators(safeTask, [
        ...(Array.isArray(extraItems) ? extraItems : extraItems ? [extraItems as NisarHierarchyItemInput] : []),
        ...(safeTask.items ?? []),
        ...(safeTask.scene_items ?? []),
      ]);
    const authoritativeBand =
      detectNisarBandInText(safeTask.dataset, false) ??
      detectNisarBandInText(safeTask.source_provider_id, false) ??
      detectNisarBandInText(safeTask.name, false) ??
      detectNisarBandInText(safeTask.data_channel, true) ??
      detectNisarBandInText(safeTask.provider, true) ??
      detectNisarBandInText(safeTask.source_provider_id, true);
    const authoritativeLevel =
      detectNisarProductTypeInText(safeTask.dataset) ??
      detectNisarProductTypeInText(safeTask.source_provider_id);

    const bandSet = new Set<NisarRadarBand>(
      (cs.nisar_bands?.values ?? []).filter((b): b is NisarRadarBand => b === "L-Band" || b === "S-Band"),
    );
    let resolvedBands = NISAR_BAND_ORDER.filter((candidate) => bandSet.has(candidate));
    if (!cs.nisar_bands_complete) {
      resolvedBands = authoritativeBand
        ? [authoritativeBand]
        : resolvedBands.length > 1
          ? resolvedBands
          : [];
    } else if (resolvedBands.length === 0 && authoritativeBand) {
      resolvedBands = [authoritativeBand];
    }
    const band: NisarRadarBand | null = resolvedBands.length === 1 ? resolvedBands[0]! : null;

    const levelSet = new Set<NisarProductLevel>(
      (cs.nisar_product_types?.values ?? []).filter((l): l is NisarProductLevel => NISAR_PRODUCT_LEVELS.has(l)),
    );
    let resolvedLevels = NISAR_PRODUCT_LEVEL_ORDER.filter((candidate) => levelSet.has(candidate));
    if (!cs.nisar_product_types_complete) {
      resolvedLevels = authoritativeLevel ? [authoritativeLevel] : [];
    } else if (resolvedLevels.length === 0) {
      const fallbackLevel =
        authoritativeLevel ?? detectNisarProductTypeInText(safeTask.name);
      if (fallbackLevel) {
        resolvedLevels = [fallbackLevel];
      }
    }
    const productType: NisarProductLevel | null =
      resolvedLevels.length === 1 ? resolvedLevels[0]! : null;

    const bandSegment = resolvedBands.join(" / ");
    const levelSegment = resolvedLevels.join(" / ");
    const attributeLabel = [bandSegment, levelSegment].filter(Boolean).join(" · ") || null;
    return {
      band,
      bands: resolvedBands,
      productType,
      productTypes: resolvedLevels,
      attributeLabel,
      isSubset,
    };
  }

  const normalizedExtra: readonly NisarHierarchyItemInput[] = !extraItems
    ? []
    : Array.isArray(extraItems)
      ? extraItems
      : [extraItems as NisarHierarchyItemInput];
  const taskItemsList = safeTask.items ?? [];
  const taskSceneItemsList = safeTask.scene_items ?? [];

  const isSubset = isNisarSubsetTaskIndicators(safeTask, [
    ...normalizedExtra,
    ...taskItemsList,
    ...taskSceneItemsList,
  ]);

  const extraSummary = summarizeNisarItemList(normalizedExtra);
  const taskItemsSummary = summarizeNisarItemList(taskItemsList);
  const taskSceneItemsSummary = summarizeNisarItemList(taskSceneItemsList);

  const itemBands = new Set<NisarRadarBand>([
    ...extraSummary.bands,
    ...taskItemsSummary.bands,
    ...taskSceneItemsSummary.bands,
  ]);
  const itemLevels = new Set<NisarProductLevel>([
    ...extraSummary.levels,
    ...taskItemsSummary.levels,
    ...taskSceneItemsSummary.levels,
  ]);

  const sceneIds = (safeTask.scene_ids ?? [])
    .map((id) => (id || "").trim())
    .filter(Boolean);
  const sceneIdBands = new Set<NisarRadarBand>();
  const sceneIdLevels = new Set<NisarProductLevel>();
  let sceneIdBandDecodedCount = 0;
  let sceneIdLevelDecodedCount = 0;
  for (const sceneId of sceneIds) {
    const b = detectNisarBandInText(sceneId, false);
    if (b) {
      sceneIdBands.add(b);
      sceneIdBandDecodedCount += 1;
    }
    const l = detectNisarProductTypeInText(sceneId);
    if (l) {
      sceneIdLevels.add(l);
      sceneIdLevelDecodedCount += 1;
    }
  }

  const authoritativeBand =
    detectNisarBandInText(safeTask.dataset, false) ??
    detectNisarBandInText(safeTask.source_provider_id, false) ??
    detectNisarBandInText(safeTask.name, false) ??
    detectNisarBandInText(safeTask.data_channel, true) ??
    detectNisarBandInText(safeTask.provider, true) ??
    detectNisarBandInText(safeTask.source_provider_id, true);

  const authoritativeLevel =
    detectNisarProductTypeInText(safeTask.dataset) ??
    detectNisarProductTypeInText(safeTask.source_provider_id);

  const rawTotalCount = options?.totalCount ?? safeTask.items_count ?? null;
  const explicitTotal =
    typeof rawTotalCount === "number" && rawTotalCount > 0 ? rawTotalCount : null;

  // Evaluate each populated source independently so overlapping `extraItems` and `scene_items`
  // never sum together to mask an opaque/unseen scene.
  const sourceCoverages: Array<{
    length: number;
    effectiveCount: number;
    bandDecodedCount: number;
    levelDecodedCount: number;
  }> = [];
  if (extraSummary.count > 0) {
    sourceCoverages.push({
      length: extraSummary.count,
      effectiveCount: options?.loadedCount != null ? options.loadedCount : extraSummary.count,
      bandDecodedCount: extraSummary.bandDecodedCount,
      levelDecodedCount: extraSummary.levelDecodedCount,
    });
  }
  if (taskItemsSummary.count > 0) {
    sourceCoverages.push({
      length: taskItemsSummary.count,
      effectiveCount: taskItemsSummary.count,
      bandDecodedCount: taskItemsSummary.bandDecodedCount,
      levelDecodedCount: taskItemsSummary.levelDecodedCount,
    });
  }
  if (taskSceneItemsSummary.count > 0) {
    sourceCoverages.push({
      length: taskSceneItemsSummary.count,
      effectiveCount: taskSceneItemsSummary.count,
      bandDecodedCount: taskSceneItemsSummary.bandDecodedCount,
      levelDecodedCount: taskSceneItemsSummary.levelDecodedCount,
    });
  }
  if (sceneIds.length > 0) {
    sourceCoverages.push({
      length: sceneIds.length,
      effectiveCount: sceneIds.length,
      bandDecodedCount: sceneIdBandDecodedCount,
      levelDecodedCount: sceneIdLevelDecodedCount,
    });
  }

  const maxObservedSourceLength = sourceCoverages.reduce(
    (max, src) => Math.max(max, src.length),
    0,
  );
  const totalItems =
    explicitTotal !== null || maxObservedSourceLength > 0
      ? Math.max(explicitTotal ?? 0, maxObservedSourceLength)
      : null;

  const isSourceBandComplete = (src: (typeof sourceCoverages)[number]): boolean =>
    src.length > 0 &&
    src.bandDecodedCount === src.length &&
    (totalItems === null || (src.effectiveCount >= totalItems && src.bandDecodedCount >= totalItems));

  const isSourceProductComplete = (src: (typeof sourceCoverages)[number]): boolean =>
    src.length > 0 &&
    src.levelDecodedCount === src.length &&
    (totalItems === null || (src.effectiveCount >= totalItems && src.levelDecodedCount >= totalItems));

  const completeBandCoverage =
    sourceCoverages.length === 0
      ? totalItems === null
      : sourceCoverages.some(isSourceBandComplete);
  const completeProductCoverage =
    sourceCoverages.length === 0
      ? totalItems === null
      : sourceCoverages.some(isSourceProductComplete);

  const mergedBands = new Set<NisarRadarBand>([...itemBands, ...sceneIdBands]);
  let resolvedBands = NISAR_BAND_ORDER.filter((candidate) => mergedBands.has(candidate));
  if (!completeBandCoverage) {
    resolvedBands = authoritativeBand
      ? [authoritativeBand]
      : resolvedBands.length > 1
        ? resolvedBands
        : [];
  } else if (resolvedBands.length === 0 && authoritativeBand) {
    resolvedBands = [authoritativeBand];
  }
  const band: NisarRadarBand | null = resolvedBands.length === 1 ? resolvedBands[0]! : null;

  const mergedLevels = new Set<NisarProductLevel>([...itemLevels, ...sceneIdLevels]);
  let resolvedLevels = NISAR_PRODUCT_LEVEL_ORDER.filter((candidate) =>
    mergedLevels.has(candidate),
  );
  if (!completeProductCoverage) {
    resolvedLevels = authoritativeLevel ? [authoritativeLevel] : [];
  } else if (resolvedLevels.length === 0) {
    const fallbackLevel =
      authoritativeLevel ?? detectNisarProductTypeInText(safeTask.name);
    if (fallbackLevel) {
      resolvedLevels = [fallbackLevel];
    }
  }
  const productType: NisarProductLevel | null =
    resolvedLevels.length === 1 ? resolvedLevels[0]! : null;

  const bandSegment = resolvedBands.join(" / ");
  const levelSegment = resolvedLevels.join(" / ");
  const attributeLabel = [bandSegment, levelSegment].filter(Boolean).join(" · ") || null;

  return {
    band,
    bands: resolvedBands,
    productType,
    productTypes: resolvedLevels,
    attributeLabel,
    isSubset,
  };
}

/**
 * 纯逻辑辅助函数：根据任务类别、数据集及名称映射数据类型分类键
 */
export function taskDataTypeKey(
  task: NisarTaskClassificationInput | null | undefined
): string {
  if (!task) return "builtin:other";
  if (isOrbitTaskRecord(task)) return "builtin:precise_orbit";
  const rawDataset = (task.dataset || "").trim();
  const dataset = rawDataset === "—" || rawDataset === "-" || rawDataset === "--" ? "" : rawDataset;
  const name = (task.name || "").trim();
  const taskType = (task.task_type || "").trim().toLowerCase();
  const providerLower = (task.provider || "").trim().toLowerCase();
  const sourceProviderLower = (task.source_provider_id || "").trim().toLowerCase();

  if (
    task.category === "dem_convert" ||
    sourceProviderLower.startsWith("dem.")
  ) {
    return "builtin:dem_convert";
  }

  if (
    providerLower.includes("gacos") ||
    sourceProviderLower.includes("gacos") ||
    dataset.toLowerCase().includes("gacos") ||
    name.toUpperCase().includes("GACOS")
  ) {
    return "GACOS";
  }

  if (
    providerLower.includes("orbit") ||
    sourceProviderLower.includes("orbit") ||
    dataset.toLowerCase().includes("orbit") ||
    dataset.toLowerCase() === "poeorb" ||
    dataset.toLowerCase() === "resorb" ||
    name.includes("精密轨道") ||
    name.includes("精密軌道") ||
    name.toLowerCase().includes("precise orbit")
  ) {
    return "builtin:precise_orbit";
  }

  if (isNisarRadarTask(task)) {
    return "NISAR";
  }

  const dsLower = dataset.toLowerCase();
  const dsUpper = dataset.toUpperCase();
  const nameUpper = name.toUpperCase();

  // SWOT L2 Terrestrial Hydrology runs through NASA PO.DAAC / full-scene pipeline (source_provider may be asf.catalog).
  // Classify as unified "SWOT" BEFORE the asf.catalog Sentinel-1 fallback.
  if (
    dsLower.includes("swot") ||
    sourceProviderLower.includes("swot") ||
    providerLower.includes("swot") ||
    providerLower.includes("podaac") ||
    nameUpper.includes("SWOT")
  ) {
    return "SWOT";
  }

  if (
    taskType.startsWith("sentinel1") ||
    sourceProviderLower === "asf.catalog" ||
    sourceProviderLower === "asf.sentinel1"
  ) {
    return "Sentinel-1";
  }

  const effectiveDataset =
    dataset ||
    (sourceProviderLower.startsWith("optical.") ||
    sourceProviderLower.startsWith("science.") ||
    sourceProviderLower.startsWith("sar.")
      ? sourceProviderLower
      : "");

  if (effectiveDataset) {
    const dsLower = effectiveDataset.toLowerCase();
    const nameUpper = name.toUpperCase();
    const dsUpper = effectiveDataset.toUpperCase();

    // 光学：内部数据集 ID（如 optical.landsat.c2.l2）不直接展示给用户
    if (dsLower.includes("landsat")) {
      return "Landsat";
    }
    if (dsLower.includes("hls")) {
      return "HLS";
    }
    if (dsLower.includes("sentinel-2") || dsLower.includes("sentinel2")) {
      return "Sentinel-2";
    }
    if (dsLower.includes("sentinel-3") || dsLower.includes("sentinel3") || dsLower.includes("sentinel_3")) {
      return "Sentinel-3";
    }
    if (dsLower.includes("sentinel-5p") || dsLower.includes("sentinel5p") || dsLower.includes("sentinel_5p")) {
      return "Sentinel-5P";
    }

    if (
      dsLower === "bhoonidhi_eos04_mrs_l2b" ||
      dsLower.includes("eos04.mrs-l2b") ||
      dsLower.includes("eos-04_sar-mrs_l2b")
    ) {
      return "EOS-04 L2B";
    }
    if (
      dsLower === "bhoonidhi_resourcesat_liss4" ||
      dsLower.includes("resourcesat.liss4") ||
      dsLower.includes("liss4-mx70")
    ) {
      return "LISS-4";
    }
    if (
      dsLower === "bhoonidhi_irs1a_liss" ||
      dsLower.includes("irs1a.liss") ||
      dsLower.includes("irs-1a_liss")
    ) {
      return "IRS-1A";
    }
    if (
      dsLower === "bhoonidhi_eos04_sm" ||
      dsLower.includes("eos04.sm") ||
      dsLower.includes("eos-04_sar-mrs_sm")
    ) {
      return "EOS-04 土壤湿度";
    }

    if (
      dsLower === "opera_rtc_s1" ||
      dsLower.includes("opera_rtc_s1") ||
      dsLower.includes("opera.rtc-s1") ||
      dsLower.includes("opera_l2_rtc-s1")
    ) {
      return "OPERA RTC-S1";
    }
    if (
      dsLower === "mpc_s1_rtc" ||
      dsLower.includes("mpc_s1_rtc") ||
      dsLower.includes("mpc.sentinel-1-rtc") ||
      dsLower.includes("sentinel-1-rtc")
    ) {
      return "MPC Sentinel-1 RTC";
    }
    if (
      dsUpper === "SLC-BURST" ||
      dsUpper === "S1-BURST" ||
      dsUpper.includes("SLC-BURST") ||
      taskType.includes("burst")
    ) {
      return "Sentinel-1";
    }
    if (dsLower.includes("sentinel-1") || dsLower.includes("sentinel1") || dsLower.includes("s1")) {
      return "Sentinel-1";
    }

    if (
      dsLower.includes("alos-2") ||
      dsLower.includes("alos2") ||
      dsLower.includes("palsar-2") ||
      dsLower.includes("palsar2") ||
      nameUpper.includes("ALOS-2")
    ) {
      return "ALOS-2";
    }
    if (dsLower.includes("alos") || dsLower.includes("palsar")) {
      return "ALOS PALSAR";
    }

    if (dsLower.includes("worldcover")) {
      return "ESA WorldCover";
    }
    if (dsLower.includes("jrc_gsw") || dsLower.includes("global_surface_water")) {
      return "JRC 地表水";
    }
    if (dsLower.includes("modis_ndvi") || dsLower.includes("mod13q1")) {
      return "MODIS NDVI";
    }
    if (dsLower.includes("ecostress")) {
      return "ECOSTRESS";
    }
    if (dsLower.includes("emit")) {
      return "NASA EMIT";
    }
    if (dsLower.includes("black_marble")) {
      return "NASA 黑夜灯光";
    }
    if (dsLower.includes("enmap")) {
      return "DLR EnMAP";
    }
    if (dsLower.includes("whu_clcd") || dsLower.includes("clcd")) {
      return "WHU CLCD";
    }
    if (dsLower.includes("tum_eot20") || dsLower.includes("eot20")) {
      return "TUM EOT20";
    }
    if (dsLower.includes("era5") || dsLower.includes("open_meteo")) {
      return "ERA5 气象";
    }
    if (dsLower.includes("noaa_aws_weather") || dsLower.includes("noaa_gfs") || dsLower.includes("noaa_goes")) {
      return "NOAA 气象";
    }
    if (dsLower.includes("gem_active_faults") || dsLower.includes("gem.active-faults")) {
      return "builtin:gem_active_faults";
    }

    if (
      providerLower.includes("compat.dem") ||
      dsLower.startsWith("dem.") ||
      dsLower === "open_dem_tiles" ||
      /^(cop30|cop90|fabdem|nasadem|srtmgl1|srtm_gl1|srtm_gl1_ellipsoidal|srtmgl3|srtm_gl3|aw3d30|aw3d30_ellipsoidal|aster_gdem|aster_gdem_v3|astgtm|gem15|gem15_dtm|gem15_dsm|nisar_dem|rema|arcticdem|etopo|noaa_etopo_2022|gebco|gebco_2026)$/i.test(
        dsLower
      )
    ) {
      return "DEM 高程";
    }

    if (dsLower.includes("gee") || dsLower.includes("earthengine")) {
      return "GEE 云端影像";
    }

    if (dsLower.includes("xyz") || dsLower.includes("tile")) {
      return "瓦片底图";
    }

    return dataset;
  }

  if (
    task.category === "dem_convert" ||
    providerLower.includes("compat.dem") ||
    providerLower.startsWith("dem.")
  ) {
    return "DEM 高程";
  }
  if (providerLower.includes("compat.sar")) {
    return "SAR 影像";
  }

  if (task.provider && task.provider.trim()) {
    return task.provider.trim();
  }

  return "builtin:other";
}

export function taskDataTypeLabel(typeKey: string): string {
  if (typeKey === "builtin:dem_convert") return t("downloads.filter.dem");
  if (typeKey === "builtin:precise_orbit") return t("downloads.filter.preciseOrbit");
  if (typeKey === "builtin:gem_active_faults") return t("downloads.filter.gemActiveFaults");
  if (typeKey === "builtin:other") return t("downloads.filter.other");
  return typeKey;
}

export function isSentinel1BurstTask(
  task: NisarTaskClassificationInput | null | undefined,
  extraItems?: NisarHierarchyItemInput | readonly NisarHierarchyItemInput[] | null,
): boolean {
  if (!task) return false;
  if (isOrbitTaskRecord(task)) return false;
  if (task.card_summary?.is_burst_task) return true;
  const dsUpper = (task.dataset || "").trim().toUpperCase();
  const taskTypeLower = (task.task_type || "").trim().toLowerCase();
  const nameUpper = (task.name || "").trim().toUpperCase();
  if (
    dsUpper === "SLC-BURST" ||
    dsUpper === "S1-BURST" ||
    dsUpper.includes("SLC-BURST") ||
    taskTypeLower.includes("burst") ||
    nameUpper.includes("SLC-BURST")
  ) {
    return true;
  }
  const extraList: readonly NisarHierarchyItemInput[] = !extraItems
    ? []
    : Array.isArray(extraItems)
      ? extraItems
      : [extraItems as NisarHierarchyItemInput];
  const candidates: readonly NisarHierarchyItemInput[] = [
    ...extraList,
    ...(task.items ?? []),
    ...(task.scene_items ?? []),
  ];
  for (const item of candidates) {
    if ((item as { is_burst_asset?: boolean }).is_burst_asset === true) {
      return true;
    }
    const meta = item.metadata;
    if (meta && typeof meta === "object") {
      const mds = typeof meta.dataset === "string" ? meta.dataset.trim().toUpperCase() : "";
      const mfam = typeof meta.product_family === "string" ? meta.product_family.trim().toUpperCase() : "";
      const msrc = typeof meta.source_item_id === "string" ? meta.source_item_id.trim().toUpperCase() : "";
      if (
        mds === "SLC-BURST" ||
        mfam === "BURST" ||
        msrc.startsWith("ASF::SLC-BURST::") ||
        Boolean(meta.burst_asset_policy)
      ) {
        return true;
      }
    }
    const dest = typeof item.destination === "string" ? item.destination : "";
    if (dest && /-BURST[\\/]/i.test(dest)) {
      return true;
    }
  }
  return (task.scene_ids ?? []).some((id) => /-BURST$/i.test((id || "").trim()));
}

function combinedBurstStatus(statuses: readonly TaskLifecycleStatus[]): TaskLifecycleStatus {
  if (statuses.some((s) => s === "running")) return "running";
  if (statuses.length > 0 && statuses.every((s) => s === "completed")) return "completed";
  if (statuses.some((s) => s === "failed")) return "failed";
  if (statuses.some((s) => s === "interrupted")) return "interrupted";
  if (statuses.some((s) => s === "paused")) return "paused";
  if (statuses.some((s) => s === "queued")) return "queued";
  if (statuses.some((s) => s === "cancelled")) return "cancelled";
  return statuses[0] ?? "queued";
}

function sortAssetBasenames(names: Iterable<string>): string[] {
  const unique = Array.from(new Set(Array.from(names).map((n) => n.trim()).filter(Boolean)));
  const rank = (name: string) => {
    const lower = name.toLowerCase();
    if (lower.endsWith(".tiff") || lower.endsWith(".tif")) return 0;
    if (lower.endsWith(".xml")) return 1;
    return 2;
  };
  return unique.sort((a, b) => rank(a) - rank(b) || a.localeCompare(b));
}

export function burstExtensionSummary(assetBasenames: readonly string[] | undefined): string | null {
  if (!assetBasenames || assetBasenames.length < 2) return null;
  const exts = Array.from(
    new Set(
      sortAssetBasenames(assetBasenames)
        .map((name) => {
          const idx = name.lastIndexOf(".");
          return idx >= 0 ? name.slice(idx).toLowerCase() : "";
        })
        .filter(Boolean),
    ),
  );
  if (exts.length < 2) return null;
  return exts.join(" + ");
}

/**
 * Group ASF Sentinel-1 SLC-BURST companion files (`.tiff` + `.xml` sharing the
 * same canonical Burst scene ID) into one logical row for the Download Center
 * expanded list while preserving every member `item_id` for pause/resume/cancel/retry.
 * Non-burst items pass through untouched.
 */
export function groupBurstCompanionItems(items: readonly TaskSceneItem[]): TaskSceneItem[] {
  if (items.length <= 1) return [...items];
  const isCandidateBurstItem = (item: TaskSceneItem): boolean => {
    if (item.is_burst_asset) return true;
    const dest = item.destination ?? "";
    if (dest && /-BURST[\\/]/i.test(dest)) return true;
    const key = (item.burst_group_key ?? item.scene_id ?? "").trim();
    return Boolean(key && /-BURST$/i.test(key));
  };
  const burstParentDir = (item: TaskSceneItem): string | null => {
    const dest = (item.destination ?? "").trim();
    if (!dest) return null;
    const normalized = dest.replace(/\\/g, "/");
    const slashIdx = normalized.lastIndexOf("/");
    return slashIdx > 0 ? normalized.slice(0, slashIdx) : null;
  };
  const burstAssetRole = (item: TaskSceneItem): "tiff" | "xml" | "other" => {
    const names = [
      ...(item.asset_basenames ?? []),
      item.destination?.split(/[\\/]+/).pop() ?? "",
    ];
    if (names.some((n) => /\.tiff?$/i.test(n))) return "tiff";
    if (names.some((n) => /\.xml$/i.test(n))) return "xml";
    return "other";
  };
  const isAlreadyGrouped = (item: TaskSceneItem): boolean =>
    (item.member_item_ids?.length ?? 0) > 1 || (item.burst_member_count ?? 1) > 1;

  interface BurstGroupBucket {
    baseKey: string;
    outputIdx: number;
    members: TaskSceneItem[];
    parentDir: string | null;
    hasTiff: boolean;
    hasXml: boolean;
    memberIds: Set<string>;
  }

  const output: TaskSceneItem[] = [];
  const bucketsByBaseKey = new Map<string, BurstGroupBucket[]>();
  const allBuckets: BurstGroupBucket[] = [];

  for (const item of items) {
    const baseKey = (item.burst_group_key ?? item.scene_id ?? "").trim();
    if (!isCandidateBurstItem(item) || !baseKey) {
      output.push(item);
      continue;
    }
    const itemDir = burstParentDir(item);
    const role = burstAssetRole(item);
    const alreadyGrouped = isAlreadyGrouped(item);
    const itemId = item.item_id?.trim() || "";
    const candidates = bucketsByBaseKey.get(baseKey) ?? [];

    let target: BurstGroupBucket | undefined;
    if (!alreadyGrouped) {
      target = candidates.find((bucket) => {
        if (bucket.members.length >= 2) return false;
        if (bucket.members.some((m) => isAlreadyGrouped(m))) return false;
        if (itemDir && bucket.parentDir && itemDir !== bucket.parentDir) return false;
        if (itemId && bucket.memberIds.has(itemId)) return false;
        if (role === "tiff" && bucket.hasTiff) return false;
        if (role === "xml" && bucket.hasXml) return false;
        return true;
      });
    }

    if (target) {
      target.members.push(item);
      if (!target.parentDir && itemDir) target.parentDir = itemDir;
      if (role === "tiff") target.hasTiff = true;
      if (role === "xml") target.hasXml = true;
      if (itemId) target.memberIds.add(itemId);
    } else {
      const bucket: BurstGroupBucket = {
        baseKey,
        outputIdx: output.length,
        members: [item],
        parentDir: itemDir,
        hasTiff: role === "tiff",
        hasXml: role === "xml",
        memberIds: new Set(itemId ? [itemId] : []),
      };
      output.push(item);
      allBuckets.push(bucket);
      if (candidates.length === 0) {
        bucketsByBaseKey.set(baseKey, [bucket]);
      } else {
        candidates.push(bucket);
      }
    }
  }

  const usedGroupKeys = new Set<string>();
  const allocateGroupKey = (baseKey: string, primary: TaskSceneItem, bucketIdx: number): string => {
    if (!usedGroupKeys.has(baseKey)) {
      usedGroupKeys.add(baseKey);
      return baseKey;
    }
    const suffix = primary.item_id?.trim() || `slot-${bucketIdx}`;
    let candidate = `${baseKey}::${suffix}`;
    let attempt = 1;
    while (usedGroupKeys.has(candidate)) {
      attempt += 1;
      candidate = `${baseKey}::${suffix}-${attempt}`;
    }
    usedGroupKeys.add(candidate);
    return candidate;
  };

  for (let bIdx = 0; bIdx < allBuckets.length; bIdx += 1) {
    const bucket = allBuckets[bIdx]!;
    const { baseKey, outputIdx, members } = bucket;
    const hasCollision = (bucketsByBaseKey.get(baseKey)?.length ?? 0) > 1;
    if (members.length <= 1) {
      if (hasCollision) {
        const only = members[0]!;
        const uniqueKey = allocateGroupKey(baseKey, only, bIdx);
        output[outputIdx] = {
          ...only,
          is_burst_asset: true,
          burst_group_key: uniqueKey,
        };
      } else {
        usedGroupKeys.add(baseKey);
      }
      continue;
    }
    const primary =
      members.find((m) => (m.asset_basenames ?? []).some((n) => /\.tiff?$/i.test(n))) ??
      members.find((m) => /\.tiff?$/i.test(m.destination ?? "")) ??
      members[0]!;
    const groupKey = allocateGroupKey(baseKey, primary, bIdx);
    const doneBytes = members.reduce(
      (sum, m) => sum + (typeof m.done_bytes === "number" && Number.isFinite(m.done_bytes) ? m.done_bytes : 0),
      0,
    );
    const knownPositiveTotals = members
      .map((m) => (typeof m.total_bytes === "number" && Number.isFinite(m.total_bytes) && m.total_bytes > 0 ? m.total_bytes : null))
      .filter((v): v is number => v !== null);
    const totalBytes =
      knownPositiveTotals.length > 0
        ? knownPositiveTotals.reduce((sum, v) => sum + v, 0)
        : null;
    const memberIds = Array.from(
      new Set(
        members
          .flatMap((m) => (m.member_item_ids && m.member_item_ids.length > 0 ? m.member_item_ids : m.item_id ? [m.item_id] : []))
          .filter(Boolean),
      ),
    );
    const memberStatuses: Record<string, TaskLifecycleStatus> = {};
    for (const member of members) {
      if (member.member_statuses) {
        Object.assign(memberStatuses, member.member_statuses);
      } else if (member.item_id) {
        memberStatuses[member.item_id] = member.status;
      }
    }
    const basenames = sortAssetBasenames(
      members.flatMap((m) => {
        if (m.asset_basenames && m.asset_basenames.length > 0) return m.asset_basenames;
        const destBase = m.destination?.split(/[\\/]+/).pop()?.trim() ?? "";
        return destBase ? [destBase] : [];
      }),
    );
    const failure = members.find((m) => m.failure?.reason_zh)?.failure ?? null;
    output[outputIdx] = {
      ...primary,
      scene_id: baseKey,
      status: combinedBurstStatus(members.map((m) => m.status)),
      done_bytes: doneBytes,
      total_bytes: totalBytes,
      failure,
      is_burst_asset: true,
      burst_group_key: groupKey,
      ...(memberIds.length > 0 ? { item_id: primary.item_id ?? memberIds[0], member_item_ids: memberIds } : {}),
      ...(Object.keys(memberStatuses).length > 0 ? { member_statuses: memberStatuses } : {}),
      ...(basenames.length > 0 ? { asset_basenames: basenames } : {}),
      burst_member_count: members.length,
    };
  }

  return output;
}

export type ItemActionEligibilityKind = "pause" | "resume" | "retry" | "cancel";

/**
 * Filter a (possibly grouped Burst) row's member item_ids to only those eligible
 * for the requested action, preventing e.g. `retry` from hitting an already
 * completed `.tiff` sibling when only `.xml` failed.
 */
export function eligibleMemberIdsForAction(
  item: Pick<TaskSceneItem, "item_id" | "status" | "member_item_ids" | "member_statuses">,
  action: ItemActionEligibilityKind,
  options?: { parentPaused?: boolean },
): string[] {
  const parentPaused = options?.parentPaused === true;
  const memberIds =
    item.member_item_ids && item.member_item_ids.length > 0
      ? item.member_item_ids
      : item.item_id
        ? [item.item_id]
        : [];
  if (memberIds.length === 0) return [];
  // A paused parent task holds every non-terminal member paused, so the member
  // is only resumable (never pausable) until the parent resumes.
  const effectiveStatus = (status: TaskLifecycleStatus): TaskLifecycleStatus =>
    parentPaused && (status === "queued" || status === "running" || status === "paused")
      ? "paused"
      : status;
  const isEligible = (status: TaskLifecycleStatus): boolean => {
    const resolved = effectiveStatus(status);
    switch (action) {
      case "pause":
        return !parentPaused && (resolved === "queued" || resolved === "running");
      case "resume":
        return resolved === "paused";
      case "retry":
        return resolved === "failed" || resolved === "cancelled" || resolved === "interrupted";
      case "cancel":
        return resolved === "queued" || resolved === "running" || resolved === "paused";
    }
  };
  return memberIds.filter((id) => {
    const memberStatus = item.member_statuses?.[id] ?? item.status;
    return isEligible(memberStatus);
  });
}

export type PartialPausedItemStatus = TaskLifecycleStatus | "active" | "skipped";

export interface PartialPausedBadge {
  count: number;
  unit: "scenes" | "files";
}

export interface PartialPausedCountInput extends Omit<NisarTaskClassificationInput, "scene_items"> {
  status: TaskLifecycleStatus;
  items_count?: number;
  items_unit?: "scenes" | "files";
  completed_items_count?: number;
  failed_items_count?: number;
  paused_items_count?: number;
  skipped_items_count?: number;
  cancelled_items_count?: number;
  scene_ids?: readonly string[] | null;
  scene_items?: ReadonlyArray<TaskSceneItem | { status: PartialPausedItemStatus }> | null;
}

function isGroupableSceneItem(
  item: TaskSceneItem | { status: PartialPausedItemStatus },
): item is TaskSceneItem {
  return (
    typeof item === "object" &&
    item !== null &&
    ("scene_id" in item || "burst_group_key" in item || "is_burst_asset" in item)
  );
}

/**
 * Single source of truth for the partial-paused pill badge across
 * DownloadTaskRow, TaskCard, and TaskDetailView.
 *
 * - Returns null when the task is not running/queued, has <= 1 logical item,
 *   has 0 paused items, or has all remaining non-terminal items paused.
 * - For Sentinel-1 SLC-BURST tasks (2 raw .tiff/.xml items per logical Burst):
 *   * Single-scene Burst (`card_summary.burst_logical_count === 1` or grouped length <= 1)
 *     always returns null even in a split-companion state.
 *   * When full un-truncated items are loaded, groups via `groupBurstCompanionItems`
 *     first and counts strictly against grouped logical Burst items.
 *   * When unloaded/truncated, never feeds 2x raw asset counts into `"scenes"`:
 *     uses paired logical Burst derivation when `items_count === 2 * burst_logical_count`
 *     and paused count is even, otherwise falls back to bounded `"files"` unit.
 * - For `items_unit === "files"` tasks (e.g. optical band subsets), returns `unit: "files"`.
 */
export function computePartialPausedBadge(
  task: PartialPausedCountInput,
  loadedRawItems?: ReadonlyArray<TaskSceneItem | { status: PartialPausedItemStatus }> | null,
  options?: { isPageTruncated?: boolean; isBurstTask?: boolean },
): PartialPausedBadge | null {
  if (task.status !== "running" && task.status !== "queued") {
    return null;
  }

  const isTruncated = options?.isPageTruncated === true;
  const candidateItems =
    loadedRawItems && loadedRawItems.length > 0
      ? loadedRawItems
      : task.scene_items && task.scene_items.length > 0
        ? task.scene_items
        : null;

  const isBurst =
    options?.isBurstTask ??
    isSentinel1BurstTask(
      task as NisarTaskClassificationInput,
      candidateItems as readonly NisarHierarchyItemInput[] | null,
    );

  const rawTotalItems =
    typeof task.items_count === "number" && Number.isFinite(task.items_count) && task.items_count > 0
      ? Math.floor(task.items_count)
      : candidateItems && candidateItems.length > 0
        ? candidateItems.length
        : task.scene_ids && task.scene_ids.length > 0
          ? task.scene_ids.length
          : 0;

  const countFromStatusList = (
    items: ReadonlyArray<{ status: PartialPausedItemStatus }>,
  ): { paused: number; remaining: number } => {
    let paused = 0;
    let remaining = 0;
    for (const item of items) {
      if (item.status === "paused") {
        paused += 1;
        remaining += 1;
      } else if (item.status === "running" || item.status === "active" || item.status === "queued") {
        remaining += 1;
      }
    }
    return { paused, remaining };
  };

  const countRawSummary = (): { paused: number; remaining: number } => {
    const paused =
      typeof task.paused_items_count === "number" && Number.isFinite(task.paused_items_count)
        ? Math.max(0, Math.floor(task.paused_items_count))
        : candidateItems
          ? candidateItems.filter((item) => item.status === "paused").length
          : 0;
    const completed = Math.max(0, Math.floor(task.completed_items_count ?? 0));
    const failed = Math.max(0, Math.floor(task.failed_items_count ?? 0));
    const skipped = Math.max(0, Math.floor(task.skipped_items_count ?? 0));
    const cancelled = Math.max(0, Math.floor(task.cancelled_items_count ?? 0));
    const remaining = Math.max(0, rawTotalItems - completed - failed - skipped - cancelled);
    return { paused, remaining };
  };

  const boundedBadge = (
    paused: number,
    remaining: number,
    unit: "scenes" | "files",
  ): PartialPausedBadge | null => {
    if (paused <= 0 || remaining <= 0 || paused >= remaining) {
      return null;
    }
    return { count: paused, unit };
  };

  if (isBurst) {
    const logicalTotal = task.card_summary?.burst_logical_count;
    if (typeof logicalTotal === "number" && Number.isFinite(logicalTotal) && logicalTotal <= 1) {
      return null;
    }

    if (
      candidateItems &&
      !isTruncated &&
      rawTotalItems > 0 &&
      candidateItems.length >= rawTotalItems
    ) {
      const groupable = candidateItems.every(isGroupableSceneItem);
      const logicalItems = groupable
        ? groupBurstCompanionItems(candidateItems)
        : candidateItems;
      if (logicalItems.length <= 1) {
        return null;
      }
      const { paused, remaining } = countFromStatusList(logicalItems);
      return boundedBadge(paused, remaining, task.items_unit === "files" ? "files" : "scenes");
    }

    // Unloaded or truncated Burst task: never feed 2x raw asset counts into "scenes".
    if (rawTotalItems <= 1) {
      return null;
    }
    const { paused: rawPaused, remaining: rawRemaining } = countRawSummary();
    if (rawPaused <= 0 || rawRemaining <= 0 || rawPaused >= rawRemaining) {
      return null;
    }
    if (
      task.items_unit !== "files" &&
      typeof logicalTotal === "number" &&
      Number.isFinite(logicalTotal) &&
      logicalTotal > 1 &&
      rawTotalItems === logicalTotal * 2 &&
      rawPaused % 2 === 0
    ) {
      const logicalCompleted =
        typeof task.card_summary?.burst_completed_count === "number" &&
        Number.isFinite(task.card_summary.burst_completed_count) &&
        task.card_summary.burst_completed_count >= 0
          ? Math.floor(task.card_summary.burst_completed_count)
          : Math.floor(Math.max(0, Math.floor(task.completed_items_count ?? 0)) / 2);
      const rawTerminalOther =
        Math.max(0, Math.floor(task.failed_items_count ?? 0)) +
        Math.max(0, Math.floor(task.skipped_items_count ?? 0)) +
        Math.max(0, Math.floor(task.cancelled_items_count ?? 0));
      const logicalRemaining = Math.max(
        0,
        Math.floor(logicalTotal) - logicalCompleted - Math.floor(rawTerminalOther / 2),
      );
      return boundedBadge(Math.floor(rawPaused / 2), logicalRemaining, "scenes");
    }
    return boundedBadge(rawPaused, rawRemaining, "files");
  }

  if (rawTotalItems <= 1) {
    return null;
  }

  const unit: "scenes" | "files" = task.items_unit === "files" ? "files" : "scenes";
  if (candidateItems && !isTruncated && candidateItems.length >= rawTotalItems) {
    const { paused, remaining } = countFromStatusList(candidateItems);
    return boundedBadge(paused, remaining, unit);
  }
  const { paused, remaining } = countRawSummary();
  return boundedBadge(paused, remaining, unit);
}

/**
 * Compute task-wide logical Burst display counts without truncating multi-page
 * tasks to page 0 (`MAX_UI_TASK_PAGE_SIZE = 100`).
 */
export function computeBurstDisplayCounts(input: {
  itemsCount: number;
  completedItemsCount: number | null | undefined;
  taskStatus: string;
  itemsUnit?: string | null;
  isOrbitTask: boolean;
  isBurstTask: boolean;
  rawSceneItems: readonly TaskSceneItem[] | null | undefined;
  groupedSceneItems: readonly TaskSceneItem[] | null | undefined;
  hiddenCount: number;
  burstLogicalCount?: number | null;
  burstCompletedCount?: number | null;
}): { done: number; total: number; unit: "scenes" | "files" } {
  const {
    itemsCount,
    completedItemsCount,
    taskStatus,
    itemsUnit,
    isOrbitTask,
    isBurstTask,
    rawSceneItems,
    groupedSceneItems,
    hiddenCount,
    burstLogicalCount,
    burstCompletedCount,
  } = input;
  const fallbackDone =
    typeof completedItemsCount === "number"
      ? completedItemsCount
      : taskStatus === "completed"
        ? itemsCount
        : 0;
  if (isOrbitTask) return { done: fallbackDone, total: itemsCount, unit: "files" };
  const hasLoadedFullPage =
    isBurstTask &&
    Boolean(
      rawSceneItems &&
        groupedSceneItems &&
        rawSceneItems.length > 0 &&
        rawSceneItems.length >= itemsCount &&
        hiddenCount <= 0,
    );
  const hasGroupedPairs =
    isBurstTask &&
    Boolean(
      rawSceneItems &&
        groupedSceneItems &&
        rawSceneItems.length > 0 &&
        groupedSceneItems.length < rawSceneItems.length,
    );
  if (hasLoadedFullPage && hasGroupedPairs) {
    return {
      done: groupedSceneItems!.filter((item) => item.status === "completed").length,
      total: groupedSceneItems!.length,
      unit: "scenes",
    };
  }
  if (isBurstTask && typeof burstLogicalCount === "number" && burstLogicalCount > 0) {
    if (taskStatus === "completed") {
      return {
        done: burstLogicalCount,
        total: burstLogicalCount,
        unit: "scenes",
      };
    }
    if (typeof burstCompletedCount === "number" && burstCompletedCount >= 0) {
      return {
        done: Math.min(burstCompletedCount, burstLogicalCount),
        total: burstLogicalCount,
        unit: "scenes",
      };
    }
    if (hasLoadedFullPage) {
      return {
        done: groupedSceneItems!.filter((item) => item.status === "completed").length,
        total: groupedSceneItems!.length,
        unit: "scenes",
      };
    }
  }
  if (!hasGroupedPairs) {
    return {
      done: fallbackDone,
      total: itemsCount,
      unit: itemsUnit === "files" ? "files" : "scenes",
    };
  }
  // Multi-page task: never clamp total to page-0 length and never estimate
  // completed Burst scenes as floor(completedFiles / 2) (which would miscount
  // 1 file from Burst A + 1 file from Burst B as 1 completed Burst).
  const groupedBurstItems = groupedSceneItems!.filter((item) => item.is_burst_asset);
  const allObservedArePairs =
    groupedBurstItems.length > 0 &&
    groupedBurstItems.every((item) => item.burst_member_count === 2);
  if (taskStatus === "completed" && allObservedArePairs && itemsCount % 2 === 0) {
    return {
      done: itemsCount / 2,
      total: itemsCount / 2,
      unit: "scenes",
    };
  }
  return {
    done: fallbackDone,
    total: itemsCount,
    unit: "files",
  };
}

export function taskProductBadgeMeta(
  task: NisarTaskClassificationInput | null | undefined,
  extraItems?: NisarHierarchyItemInput | readonly NisarHierarchyItemInput[] | null,
): { label: string; isSubset: boolean; modeLabel: string | null } {
  const typeKey = taskDataTypeKey(task);
  if (typeKey === "builtin:precise_orbit") {
    const auxUpper = (task?.auxiliary_kind || "").trim().toUpperCase();
    const dsUpper = (task?.dataset || "").trim().toUpperCase();
    return {
      label: auxUpper === "AUX_RESORB" || dsUpper === "RESORB" ? "RESORB" : "POEORB",
      isSubset: false,
      modeLabel: null,
    };
  }
  const nisarMeta = nisarTaskHierarchyMeta(task, extraItems);
  if (nisarMeta) {
    return {
      label: nisarMeta.attributeLabel ?? "",
      isSubset: nisarMeta.isSubset,
      modeLabel: null,
    };
  }
  if (isSentinel1BurstTask(task, extraItems)) {
    return {
      label: "SLC-BURST",
      isSubset: false,
      modeLabel: null,
    };
  }
  if (typeKey === "Sentinel-1") {
    const taskType = (task?.task_type || "").trim().toLowerCase();
    const dsUpper = (task?.dataset || "").trim().toUpperCase();
    const nameUpper = (task?.name || "").trim().toUpperCase();
    let subtype = "";
    if (taskType === "sentinel1_grd" || dsUpper.includes("GRD") || nameUpper.includes("GRD")) {
      subtype = "GRD";
    } else if (taskType === "sentinel1_slc" || dsUpper.includes("SLC") || nameUpper.includes("SLC")) {
      subtype = "SLC";
    } else if (taskType === "sentinel1_raw" || dsUpper.includes("RAW") || nameUpper.includes("RAW")) {
      subtype = "RAW";
    } else if (taskType === "sentinel1_ocn" || dsUpper.includes("OCN") || nameUpper.includes("OCN")) {
      subtype = "OCN";
    }
    return {
      label: subtype,
      isSubset: false,
      modeLabel: null,
    };
  }
  const baseLabel = taskDataTypeLabel(typeKey);
  return {
    label: baseLabel,
    isSubset: false,
    modeLabel: null,
  };
}

const CANONICAL_TASK_DISPLAY_NAME_MAP: Record<string, string> = {
  COP30: "Copernicus DEM 30m (GLO-30)",
  COP90: "Copernicus DEM 90m (GLO-90)",
  get FABDEM() { return t("downloads.datasetNames.FABDEM"); },
  get NASADEM() { return t("downloads.datasetNames.NASADEM"); },
  get SRTMGL1() { return t("downloads.datasetNames.SRTMGL1"); },
  get SRTM_GL1() { return t("downloads.datasetNames.SRTMGL1"); },
  get SRTM_GL1_ELLIPSOIDAL() { return t("downloads.datasetNames.SRTM_GL1_ELLIPSOIDAL"); },
  get SRTMGL3() { return t("downloads.datasetNames.SRTMGL3"); },
  get SRTM_GL3() { return t("downloads.datasetNames.SRTMGL3"); },
  AW3D30: "ALOS World 3D 30m (AW3D30)",
  get AW3D30_ELLIPSOIDAL() { return t("downloads.datasetNames.AW3D30_ELLIPSOIDAL"); },
  ASTER_GDEM: "ASTER GDEM v3 30m",
  ASTER_GDEM_V3: "ASTER GDEM v3 30m",
  ASTGTM: "ASTER GDEM v3 30m",
  get GEM15() { return t("downloads.datasetNames.GEM15"); },
  get GEM15_DTM() { return t("downloads.datasetNames.GEM15_DTM"); },
  get GEM15_DSM() { return t("downloads.datasetNames.GEM15_DSM"); },
  NISAR_DEM: "NISAR Copernicus DEM",
  get GEBCO_2026() { return t("downloads.datasetNames.GEBCO_2026"); },
  get NOAA_ETOPO_2022() { return t("downloads.datasetNames.NOAA_ETOPO_2022"); },
  get ALOS_PALSAR_MOSAIC() { return t("downloads.datasetNames.ALOS_PALSAR_MOSAIC"); },
  get ESA_WORLDCOVER() { return t("downloads.datasetNames.ESA_WORLDCOVER"); },
  get JRC_GSW() { return t("downloads.datasetNames.JRC_GSW"); },
  get MODIS_NDVI() { return t("downloads.datasetNames.MODIS_NDVI"); },
  get SENTINEL_5P() { return t("downloads.datasetNames.SENTINEL_5P"); },
  get NASA_ECOSTRESS() { return t("downloads.datasetNames.NASA_ECOSTRESS"); },
  get NASA_EMIT() { return t("downloads.datasetNames.NASA_EMIT"); },
  get SWOT_L2_HYDROLOGY() { return t("downloads.datasetNames.SWOT_L2_HYDROLOGY"); },
  get SWOT_L2_HR() { return t("downloads.datasetNames.SWOT_L2_HYDROLOGY"); },
  get "SCIENCE.SWOT.L2-HR.HYDROLOGY.V1"() { return t("downloads.datasetNames.SWOT_L2_HYDROLOGY"); },
  get NASA_BLACK_MARBLE() { return t("downloads.datasetNames.NASA_BLACK_MARBLE"); },
  get DLR_ENMAP() { return t("downloads.datasetNames.DLR_ENMAP"); },
  get WHU_CLCD() { return t("downloads.datasetNames.WHU_CLCD"); },
  get TUM_EOT20() { return t("downloads.datasetNames.TUM_EOT20"); },
  get OPEN_METEO_ERA5() { return t("downloads.datasetNames.OPEN_METEO_ERA5"); },
  get NOAA_AWS_WEATHER() { return t("downloads.datasetNames.NOAA_AWS_WEATHER"); },
  BHOONIDHI_SBAND_PRODUCTS: "NISAR",
  BHOONIDHI_EOS04_MRS_L2B: "EOS-04 MRS L2B (ARD)",
  BHOONIDHI_RESOURCESAT_LISS4: "ResourceSat-2/2A LISS-4",
  get BHOONIDHI_IRS1A_LISS() { return t("downloads.datasetNames.BHOONIDHI_IRS1A_LISS"); },
  get BHOONIDHI_EOS04_SM() { return t("downloads.datasetNames.BHOONIDHI_EOS04_SM"); },
  OPERA_RTC_S1: "NASA OPERA RTC-S1 (30 m COG)",
  MPC_S1_RTC: "Sentinel-1 RTC (MPC 10m COG)",
  get GEM_ACTIVE_FAULTS() { return t("downloads.datasetNames.GEM_ACTIVE_FAULTS"); },
  get "GEODESY.GEM.ACTIVE-FAULTS.V1"() { return t("downloads.datasetNames.GEM_ACTIVE_FAULTS"); },
  NISAR_HDF5_SUBSET: "NISAR",
  NISAR_PRODUCTS: "NISAR",
  NISAR_ASF_CMR: "NISAR",
  get GEE_CATALOG() { return t("downloads.datasetNames.GEE_CATALOG"); },
  get XYZ_SATELLITE_TILES() { return t("downloads.datasetNames.XYZ_SATELLITE_TILES"); },
  get XYZ_TILES() { return t("downloads.datasetNames.XYZ_SATELLITE_TILES"); },
  get "OPTICAL.LANDSAT.C2.L2"() { return t("downloads.datasetNames.OPTICAL_LANDSAT_C2_L2"); },
  get "OPTICAL.SENTINEL-2.L2A"() { return t("downloads.datasetNames.OPTICAL_SENTINEL_2_L2A"); },
  get "OPTICAL.SENTINEL-2.L1C"() { return t("downloads.datasetNames.OPTICAL_SENTINEL_2_L1C"); },
  get "OPTICAL.SENTINEL-3.STANDARD"() { return t("downloads.datasetNames.OPTICAL_SENTINEL_3_STANDARD"); },
  "SAR.SENTINEL-1.SLC": "Sentinel-1 SLC",
  "SAR.SENTINEL-1.GRD": "Sentinel-1 GRD",
  "SAR.NISAR.L.RSLC.PROVISIONAL.V1": "NISAR",
  "SAR.NISAR.L.RSLC.VALIDATED.V1": "NISAR",
  "SAR.NISAR.S.SSAR.RSLC.V1": "NISAR",
  "DEM.COP30.V1": "Copernicus DEM 30m (GLO-30)",
  "DEM.COP90.V1": "Copernicus DEM 90m (GLO-90)",
  get "DEM.AW3D30-ELLIPSOIDAL.V1"() { return t("downloads.datasetNames.AW3D30_ELLIPSOIDAL"); },
  get "DEM.SRTM-GL1-ELLIPSOIDAL.V1"() { return t("downloads.datasetNames.SRTM_GL1_ELLIPSOIDAL"); },
  "DEM.ASTER-GDEM.V3": "ASTER GDEM v3 30m",
};

const CANONICAL_PROVIDER_LABEL_MAP: Record<string, string> = {
  get "compat.dem"() { return t("downloads.row.unknownChannel"); },
  "compat.sar": "NASA ASF DAAC",
  get "compat.optical"() { return t("downloads.row.opticalArchive"); },
  get "compat.gacos"() { return t("downloads.row.gacosRequest"); },
  get "gacos.webform"() { return t("downloads.row.gacosRequest"); },
  "dem.cop30.v1": "Copernicus DEM 30m",
  "dem.cop90.v1": "Copernicus DEM 90m",
  "asf.catalog": "NASA ASF DAAC",
  "asf.sentinel1": "NASA ASF DAAC",
  "sentinel1.orbit": "CDSE Orbit",
  isro_bhoonidhi: "ISRO Bhoonidhi",
  bhoonidhi: "ISRO Bhoonidhi",
  asf_cmr: "NASA ASF DAAC",
  mpc_science: "Microsoft Planetary Computer",
  gem_gaf_db: "GEM Foundation",
  get nisar_subset() { return t("downloads.row.nisarClip"); },
  gee_cloud: "Google Earth Engine",
  gee: "Google Earth Engine",
  get xyz_tiles() { return t("downloads.row.tilesGlobal"); },
  get COPERNICUS_AWS() { return t("downloads.row.copPublic"); },
  OPENTOPOGRAPHY: "OpenTopography API",
  get FABDEM_PUBLIC() { return t("downloads.row.fabPublic"); },
  get GEM15_PUBLIC() { return t("downloads.row.gemPublic"); },
  NISAR_DEM_ASF: "NASA ASF NISAR DEM",
  ASF_CMR: "NASA ASF DAAC",
  CDSE: "Copernicus Data Space",
  USGS_M2M: "USGS M2M",
  MPC: "Microsoft Planetary Computer",
  EARTH_SEARCH: "Earth Search",
  BHOONIDHI: "ISRO Bhoonidhi",
  get NISAR_SUBSET() { return t("downloads.row.asfClip"); },
  get GACOS() { return t("downloads.row.gacosRequest"); },
  NASA_PODAAC_CMR: "NASA PO.DAAC",
  "nasa.podaac.earthdata": "NASA PO.DAAC / Earthdata",
  "podaac.swot.l2-hr.hydrology.v1": "NASA PO.DAAC",
  "asf.nasa.earthdata": "NASA ASF DAAC / Earthdata",
  "microsoft.planetary-computer": "Microsoft Planetary Computer",
  "element84.earth-search": "Earth Search",
  "usgs.eros.m2m": "USGS M2M",
  "copernicus.dataspace.odata": "Copernicus Data Space",
  "isro.nrsc.bhoonidhi": "ISRO Bhoonidhi",
  "comet.licsar.portal": "COMET-LiCSAR",
  comet_licsar: "COMET-LiCSAR",
  COMET_LICSAR: "COMET-LiCSAR",
  "usgs.earthquake.fdsn": "USGS Earthquake",
  "unr.ngl.geodesy": "NGL GNSS",
  "ecmwf.era5.arco": "ECMWF ERA5",
};

/** Strict badge mapping: a routing alias or unmapped code is never a channel guess. */
export function taskDataChannelLabel(provider: string | null | undefined): string {
  const raw = (provider || "").trim();
  if (!raw) return t("downloads.row.unknownChannel");
  return CANONICAL_PROVIDER_LABEL_MAP[raw] ?? CANONICAL_PROVIDER_LABEL_MAP[raw.toUpperCase()] ?? t("downloads.row.unknownChannel");
}

function stripInternalLicsarHash(raw: string): string {
  // Remove internal deterministic dedup hex hash embedded between Frame ID and date pair:
  // e.g. "LiCSAR_062D_05831_131313_bb31a0fdcaf1566eb22df28e8f_20240606_20240712.geo.cc.tif"
  //   -> "LiCSAR_062D_05831_131313_20240606_20240712.geo.cc.tif"
  return raw.replace(
    /(LiCSAR_\d{3}[AD]_\d{5}_\d{6})_[0-9a-f]{16,}_(\d{8}_\d{8})/gi,
    "$1_$2",
  );
}

const LEGACY_PRODUCT_COUNT_SUFFIX_RE =
  /\s*\(\d+\s*(?:个产品|products?|個のプロダクト)\)$/i;

function stripLegacyProductCountSuffix(raw: string): string {
  return stripInternalLicsarHash(raw.replace(LEGACY_PRODUCT_COUNT_SUFFIX_RE, "").trim());
}

/**
 * 将底层原始数据集代号（如 COP30、bhoonidhi_sband_products、内部点号 ID）规范化为人类可读名称。
 */
export function normalizeTaskDisplayName(
  task: NisarTaskClassificationInput | null | undefined,
  extraItems?: NisarHierarchyItemInput | readonly NisarHierarchyItemInput[] | null,
): string {
  if (taskDataTypeKey(task) === "builtin:precise_orbit") {
    return t("downloads.row.preciseOrbitTitle");
  }
  if (isNisarRadarTask(task)) {
    return "NISAR";
  }
  if (taskDataTypeKey(task) === "SWOT") {
    return "SWOT L2";
  }
  if (isSentinel1BurstTask(task, extraItems)) {
    return "Sentinel-1";
  }
  const rawName = stripLegacyProductCountSuffix((task?.name || "").trim());
  const fallbackDs = (task?.dataset || "").trim();
  const isXyzTileTask =
    fallbackDs.toLowerCase() === "xyz_tiles" ||
    (task?.source_provider_id || "").trim().toLowerCase() === "open_geodata.xyz_tiles";
  if (isXyzTileTask) {
    if (rawName && rawName.toLowerCase() !== "xyz_tiles" && !isInternalDatasetId(rawName)) {
      return rawName;
    }
    const sceneTitle = (
      (task as { card_summary?: { single_scene_name?: string | null } | null } | null | undefined)
        ?.card_summary?.single_scene_name || ""
    ).trim();
    if (sceneTitle && !isInternalDatasetId(sceneTitle)) {
      return sceneTitle;
    }
    return t("downloads.datasetNames.XYZ_SATELLITE_TILES");
  }
  const mappedFallback = CANONICAL_TASK_DISPLAY_NAME_MAP[fallbackDs.toUpperCase()];
  if (!rawName || (task?.category === "dem_convert" && rawName === "SAR 影像")) {
    return mappedFallback || fallbackDs || (task?.category === "dem_convert" ? t("downloads.row.demElevation") : t("downloads.row.unnamedTask"));
  }
  const direct = CANONICAL_TASK_DISPLAY_NAME_MAP[rawName.toUpperCase()];
  if (direct) return direct;
  if (isInternalDatasetId(rawName)) {
    const tail = rawName.split(".").pop()?.toUpperCase() || "";
    if (CANONICAL_TASK_DISPLAY_NAME_MAP[tail]) {
      return CANONICAL_TASK_DISPLAY_NAME_MAP[tail];
    }
  }
  return rawName;
}

/**
 * 规范化任务卡片来源提供方标签，隐藏 compat.* 等内部路由代号。
 */
export function normalizeTaskProviderLabel(
  provider: string | null | undefined,
  task?: NisarTaskClassificationInput | null,
): string {
  if (task && taskDataTypeKey(task) === "SWOT") {
    return "NASA PO.DAAC";
  }
  const raw = (provider || "").trim();
  if (!raw) return "";
  if (/^XYZ Tiles \(/i.test(raw) || raw.toLowerCase() === "open_geodata.xyz_tiles") {
    if (raw.toLowerCase() === "open_geodata.xyz_tiles") {
      const sceneTitle = (
        (task as { card_summary?: { single_scene_name?: string | null } | null } | null | undefined)
          ?.card_summary?.single_scene_name || ""
      ).trim();
      return (
        inferHumanXyzProviderFromTitle(sceneTitle) ??
        inferHumanXyzProviderFromTitle(task?.name) ??
        "XYZ Tiles"
      );
    }
    return humanXyzSourceLabel(raw);
  }
  const mapped = CANONICAL_PROVIDER_LABEL_MAP[raw] ?? CANONICAL_PROVIDER_LABEL_MAP[raw.toUpperCase()] ?? CANONICAL_PROVIDER_LABEL_MAP[raw.toLowerCase()];
  if (mapped) return mapped;
  if (isInternalDatasetId(raw)) return "";
  return raw;
}

/**
 * 判断数据集字段是否为内部机器 ID（如 optical.landsat.c2.l2、sar.nisar.s.ssar.rslc.v1）。
 * 这类 ID 只用于路由与筛选，不应出现在任务卡片的摘要文案里。
 */
export function isInternalDatasetId(dataset: string | null | undefined): boolean {
  const value = (dataset || "").trim();
  return (
    /^[a-z0-9_-]+(\.[a-z0-9_-]+)+$/.test(value) ||
    /^[a-z][a-z0-9]*(_[a-z0-9]+)+$/.test(value)
  );
}

export function shouldHideRedundantDatasetToken(dataset: string | null | undefined): boolean {
  const value = (dataset || "").trim();
  if (!value || value === "—" || value === "-" || value === "--") return true;
  if (isInternalDatasetId(value)) return true;
  return Boolean(CANONICAL_TASK_DISPLAY_NAME_MAP[value.toUpperCase()]);
}

export type DownloadStatusFilter =
  | "all"
  | "active"
  | "paused"
  | "completed"
  | "failed";

export function taskMatchesStatusFilter(
  status: string | null | undefined,
  filter: DownloadStatusFilter
): boolean {
  if (filter === "all") return true;
  const s = (status || "").trim().toLowerCase();
  if (filter === "active") {
    return s === "running" || s === "queued";
  }
  if (filter === "paused") {
    return s === "paused";
  }
  if (filter === "completed") {
    return s === "completed";
  }
  return s === "failed" || s === "cancelled" || s === "interrupted";
}

function normalizeFrequencyToken(raw: unknown): string | null {
  const text = String(raw ?? "").trim();
  if (!text) return null;
  if (/^frequencyA$/i.test(text) || /^A$/i.test(text)) return "A";
  if (/^frequencyB$/i.test(text) || /^B$/i.test(text)) return "B";
  return text;
}

function normalizeSubsetLayerToken(raw: unknown): string | null {
  const text = String(raw ?? "").trim();
  if (!text) return null;
  const parts = text.split("/").filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1]! : text;
}

function uniqueStrings(values: Array<string | null | undefined>): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const val of values) {
    if (!val || seen.has(val)) continue;
    seen.add(val);
    out.push(val);
  }
  return out;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === "object" && !Array.isArray(value));
}

const CLOUD_COVER_TOKEN_RE = /(?:cloud[-_\s]?cover|cloud[-_\s]?fraction|cloudiness|total_cloud|云量|雲量)/i;

function compactJoinValues(
  values: Array<string | null | undefined>,
  maxInline = 3,
  separator = "/",
): string | null {
  const unique = uniqueStrings(values).filter((val) => !CLOUD_COVER_TOKEN_RE.test(val));
  if (unique.length === 0) return null;
  if (unique.length <= maxInline) return unique.join(separator);
  return t("downloads.row.scienceParamMore", {
    items: unique.slice(0, 2).join(separator),
    count: unique.length - 2,
  });
}

function compactJoinValueList(
  list: TaskCardSummaryValueList | null | undefined,
  maxInline = 3,
  separator = "/",
  transform?: (raw: string) => string,
): string | null {
  if (!list) return null;
  const rawValues = transform ? list.values.map(transform) : list.values;
  const unique = uniqueStrings(rawValues).filter((val) => !CLOUD_COVER_TOKEN_RE.test(val));
  if (unique.length === 0) return null;
  const total = Math.max(list.total_unique_count, unique.length);
  if (total <= maxInline) return unique.join(separator);
  return t("downloads.row.scienceParamMore", {
    items: unique.slice(0, 2).join(separator),
    count: total - 2,
  });
}

function summarizeFromCardSummary(
  task: NisarTaskClassificationInput,
  cs: TaskCardSummaryV1,
  typeKey: string,
): string | null {
  const formatMaterializedOrbit = (raw: string): string => {
    const dir = normalizeOrbitDir(raw);
    return dir ? formatOrbitLabel(dir) : raw;
  };

  if (isNisarRadarTask(task)) {
    if (cs.is_nisar_subset || isNisarSubsetTaskIndicators(task, [])) {
      const parts: string[] = [];
      const freqSummary = compactJoinValueList(cs.nisar_subset?.frequencies, 3, "/");
      if (freqSummary) {
        parts.push(t("downloads.row.subsetParamBand", { value: freqSummary }));
      }
      const polSummary = compactJoinValueList(cs.nisar_subset?.polarizations, 3, "/");
      if (polSummary) {
        parts.push(t("downloads.row.subsetParamPolarization", { value: polSummary }));
      } else {
        const layerSummary = compactJoinValueList(cs.nisar_subset?.layers, 3, ", ");
        if (layerSummary) {
          parts.push(t("downloads.row.subsetParamLayers", { value: layerSummary }));
        }
      }
      return parts.length > 0 ? parts.join(" · ") : null;
    }

    if (
      (cs.nisar_frequencies?.values.length ?? 0) === 0 &&
      (cs.nisar_polarizations?.values.length ?? 0) === 0 &&
      (cs.orbit_directions?.values.length ?? 0) === 0 &&
      (cs.relative_orbits?.values.length ?? 0) === 0
    ) {
      return summarizeNisarFullScene(task, []);
    }
    const parts: string[] = [];
    const freqSummary = compactJoinValueList(cs.nisar_frequencies, 3, "/");
    if (freqSummary) parts.push(t("downloads.row.subsetParamBand", { value: freqSummary }));
    const polSummary = compactJoinValueList(cs.nisar_polarizations, 3, "/");
    if (polSummary) parts.push(t("downloads.row.subsetParamPolarization", { value: polSummary }));
    const orbitSummary = compactJoinValueList(cs.orbit_directions, 3, "/", formatMaterializedOrbit);
    if (orbitSummary) parts.push(orbitSummary);
    const trackSummary = compactJoinValueList(cs.relative_orbits, 3, "/");
    if (trackSummary) parts.push(t("downloads.row.scienceTrack", { value: trackSummary }));
    return parts.length > 0 ? parts.join(" · ") : null;
  }

  if (task.category === "dem_convert" || typeKey === "DEM 高程" || typeKey === "builtin:dem_convert") {
    const datasetUpper = (task.dataset || "").trim().toUpperCase();
    const sourceProvUpper = (task.source_provider_id || "").trim().toUpperCase();
    const taskRes = DEM_RESOLUTION_MAP[datasetUpper] ?? DEM_RESOLUTION_MAP[sourceProvUpper] ?? null;
    const resSummary =
      compactJoinValueList(cs.dem_resolutions, 3, "/") ??
      (taskRes ? compactJoinValues([taskRes], 3, "/") : null);

    let datumLabel: string | null = null;
    if (cs.dem_vertical_datum === "wgs84_ellipsoid") {
      datumLabel = t("downloads.row.scienceDatumWgs84");
    } else if (cs.dem_vertical_datum === "egm2008") {
      datumLabel = t("downloads.row.scienceDatumOrthometric", { datum: "EGM2008" });
    } else if (cs.dem_vertical_datum === "egm96") {
      datumLabel = t("downloads.row.scienceDatumOrthometric", { datum: "EGM96" });
    }

    const fallbackFormats: string[] = [];
    if ((cs.dem_formats?.values.length ?? 0) === 0 && cs.dem_deliverables) {
      if (cs.dem_deliverables.has_geotiff) fallbackFormats.push("GeoTIFF");
      if (cs.dem_deliverables.has_sarscape_dem) fallbackFormats.push("SARscape");
    }
    const formatSummary =
      compactJoinValueList(cs.dem_formats, 3, "/") ?? compactJoinValues(fallbackFormats, 3, "/");

    const parts: string[] = [];
    if (resSummary) parts.push(resSummary);
    if (datumLabel) parts.push(datumLabel);
    if (formatSummary) parts.push(formatSummary);
    return parts.length > 0 ? parts.join(" · ") : null;
  }

  if (
    typeKey === "GACOS" ||
    typeKey === "ERA5 气象" ||
    typeKey === "NOAA 气象" ||
    typeKey === "Sentinel-5P" ||
    classifyTaskDomain(task).domain === "atmospheric_correction"
  ) {
    const isGacos =
      typeKey === "GACOS" ||
      (task.source_provider_id || "").toLowerCase().includes("gacos") ||
      (task.provider || "").toLowerCase().includes("gacos") ||
      (task.dataset || "").toLowerCase().includes("gacos");
    const parts: string[] = [];
    const varSummary = compactJoinValueList(cs.atmo_variables, 3, "/");
    if (!isGacos && varSummary) {
      parts.push(t("downloads.row.scienceVariables", { value: varSummary }));
    }
    const utcSummary = compactJoinValueList(cs.atmo_utc_times, 3, "/");
    if (utcSummary) parts.push(utcSummary);
    const formatSummary = compactJoinValueList(cs.atmo_formats, 3, "/");
    if (formatSummary) parts.push(formatSummary);
    if ((cs.atmo_date_count ?? 0) > 0) {
      parts.push(t("downloads.row.scienceDateCount", { count: cs.atmo_date_count ?? 0 }));
    }
    return parts.length > 0 ? parts.join(" · ") : null;
  }

  const domain = classifyTaskDomain(task).domain;
  if (
    domain === "optical_imagery" ||
    typeKey === "Landsat" ||
    typeKey === "HLS" ||
    typeKey === "Sentinel-2" ||
    typeKey === "Sentinel-3" ||
    typeKey === "LISS-4" ||
    typeKey === "IRS-1A" ||
    typeKey === "DLR EnMAP" ||
    typeKey === "NASA EMIT" ||
    typeKey === "ECOSTRESS" ||
    typeKey === "MODIS NDVI" ||
    typeKey === "NASA 黑夜灯光" ||
    typeKey === "ESA WorldCover" ||
    typeKey === "JRC 地表水"
  ) {
    const isBandDeliveryTask =
      cs.optical_is_band_delivery ||
      task.task_type === "sentinel2_band_subset" ||
      task.items_unit === "files" ||
      /-(?:bands|assets)-(?:batch-)?/i.test(task.batch_id || "");
    const parts: string[] = [];
    const platformSummary = compactJoinValueList(cs.optical_platforms, 3, "/");
    if (platformSummary) {
      parts.push(t("downloads.row.sciencePlatform", { value: platformSummary }));
    }
    const bandSummary = compactJoinValueList(cs.optical_bands, 4, "/");
    if (bandSummary) {
      parts.push(t("downloads.row.scienceBands", { value: bandSummary }));
    } else if (!isBandDeliveryTask && cs.optical_has_full_product) {
      parts.push(t("downloads.row.scienceFullBands"));
    }
    return parts.length > 0 ? parts.join(" · ") : null;
  }

  if (typeKey === "SWOT") {
    const parts: string[] = [];
    const modeSummary = compactJoinValueList(cs.sar_modes, 3, "/");
    if (modeSummary) parts.push(modeSummary);
    const passSummary = compactJoinValueList(cs.relative_orbits, 3, "/");
    if (passSummary) parts.push(t("downloads.row.sciencePass", { value: passSummary }));
    return parts.length > 0 ? parts.join(" · ") : null;
  }

  if (
    domain === "sar_imagery" ||
    typeKey.startsWith("Sentinel-1") ||
    typeKey === "OPERA RTC-S1" ||
    typeKey === "MPC Sentinel-1 RTC" ||
    typeKey === "ALOS-2" ||
    typeKey === "ALOS PALSAR" ||
    typeKey === "EOS-04 L2B" ||
    typeKey === "EOS-04 土壤湿度" ||
    typeKey === "SAR 影像"
  ) {
    if (
      (cs.sar_modes?.values.length ?? 0) === 0 &&
      (cs.sar_subswaths?.values.length ?? 0) === 0 &&
      (cs.sar_polarizations?.values.length ?? 0) === 0 &&
      (cs.orbit_directions?.values.length ?? 0) === 0 &&
      (cs.relative_orbits?.values.length ?? 0) === 0
    ) {
      return summarizeOtherSar(task, []);
    }
    const parts: string[] = [];
    const modeSummary = compactJoinValueList(cs.sar_modes, 3, "/");
    if (modeSummary) parts.push(t("downloads.row.scienceMode", { value: modeSummary }));
    const subswathSummary = compactJoinValueList(cs.sar_subswaths, 3, "/");
    if (subswathSummary) parts.push(t("downloads.row.scienceSubswath", { value: subswathSummary }));
    const polSummary = compactJoinValueList(cs.sar_polarizations, 3, "/");
    if (polSummary) parts.push(t("downloads.row.subsetParamPolarization", { value: polSummary }));
    const orbitSummary = compactJoinValueList(cs.orbit_directions, 3, "/", formatMaterializedOrbit);
    if (orbitSummary) parts.push(orbitSummary);
    const trackSummary = compactJoinValueList(cs.relative_orbits, 3, "/");
    if (trackSummary) parts.push(t("downloads.row.scienceTrack", { value: trackSummary }));
    return parts.length > 0 ? parts.join(" · ") : null;
  }

  return null;
}

function extractScienceSummaryContext(loadedContext?: unknown): {
  loadedItems: readonly NisarHierarchyItemInput[];
  loadedMeta: Record<string, unknown> | null;
  loadedEnvelope: unknown;
} {
  if (Array.isArray(loadedContext)) {
    return {
      loadedItems: loadedContext.filter((entry): entry is NisarHierarchyItemInput => isRecord(entry)),
      loadedMeta: null,
      loadedEnvelope: null,
    };
  }
  if (!isRecord(loadedContext)) {
    return { loadedItems: [], loadedMeta: null, loadedEnvelope: null };
  }
  const hasStructuredFields =
    "items" in loadedContext || "metadata" in loadedContext || "envelope" in loadedContext;
  if (!hasStructuredFields) {
    return { loadedItems: [], loadedMeta: null, loadedEnvelope: loadedContext };
  }
  const loadedItems = Array.isArray(loadedContext.items)
    ? loadedContext.items.filter((entry): entry is NisarHierarchyItemInput => isRecord(entry))
    : [];
  const loadedMeta = isRecord(loadedContext.metadata) ? loadedContext.metadata : null;
  const loadedEnvelope = isRecord(loadedContext.envelope)
    ? loadedContext.envelope
    : loadedMeta?.nisar_subset_prepared_intent_v2_envelope ?? null;
  return { loadedItems, loadedMeta, loadedEnvelope };
}

function collectTaskScienceItems(
  task: NisarTaskClassificationInput,
  loadedContext?: unknown,
): {
  items: NisarHierarchyItemInput[];
  loadedMeta: Record<string, unknown> | null;
  loadedEnvelope: unknown;
} {
  const { loadedItems, loadedMeta, loadedEnvelope } = extractScienceSummaryContext(loadedContext);
  const items: NisarHierarchyItemInput[] = [
    ...loadedItems,
    ...(task.items ?? []),
    ...(task.scene_items ?? []),
  ];
  if (loadedMeta || loadedEnvelope) {
    items.push({
      metadata: {
        ...(loadedMeta ?? {}),
        ...(loadedEnvelope
          ? { nisar_subset_prepared_intent_v2_envelope: loadedEnvelope }
          : {}),
      },
    });
  }
  return { items, loadedMeta, loadedEnvelope };
}

function itemTextCandidates(item: NisarHierarchyItemInput): string[] {
  const meta = isRecord(item.metadata) ? item.metadata : null;
  const props = isRecord(meta?.properties) ? meta.properties : null;
  return uniqueStrings([
    typeof meta?.provider_product_id === "string" ? meta.provider_product_id.trim() : null,
    typeof meta?.primary_file_name === "string" ? meta.primary_file_name.trim() : null,
    typeof meta?.landsat_product_id === "string" ? meta.landsat_product_id.trim() : null,
    typeof meta?.scene_id === "string" ? meta.scene_id.trim() : null,
    typeof props?.ID === "string" ? props.ID.trim() : null,
    typeof props?.landsat_product_id === "string" ? props.landsat_product_id.trim() : null,
    typeof item.display_name === "string" ? item.display_name.trim() : null,
    typeof item.scene_id === "string" ? item.scene_id.trim() : null,
    typeof item.item_id === "string" ? item.item_id.trim() : null,
    typeof item.destination === "string" ? item.destination.trim() : null,
  ]);
}

function stringValue(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function positiveIntString(value: unknown): string | null {
  if (typeof value === "number" && Number.isInteger(value) && value > 0) {
    return String(value);
  }
  if (typeof value === "string" && /^\d+$/.test(value.trim())) {
    const parsed = Number.parseInt(value.trim(), 10);
    return parsed > 0 ? String(parsed) : null;
  }
  return null;
}

function normalizeOrbitDir(raw: unknown): "ascending" | "descending" | null {
  if (typeof raw !== "string") return null;
  const upper = raw.trim().toUpperCase();
  if (upper === "A" || upper === "ASC" || upper === "ASCENDING") return "ascending";
  if (upper === "D" || upper === "DESC" || upper === "DESCENDING") return "descending";
  return null;
}

function formatOrbitLabel(dir: "ascending" | "descending"): string {
  return dir === "ascending"
    ? t("downloads.row.scienceOrbitAsc")
    : t("downloads.row.scienceOrbitDesc");
}

function extractSubsetParamsFromRecord(
  meta: Record<string, unknown> | null,
  rawEnvelope: unknown,
): { frequencies: string[]; polarizations: string[]; layers: string[] } {
  let frequencies: string[] = [];
  let polarizations: string[] = [];
  let layers: string[] = [];

  if (isRecord(rawEnvelope)) {
    let intentRecord: Record<string, unknown> | null = null;
    if (
      typeof rawEnvelope.canonical_intent_json === "string" &&
      rawEnvelope.canonical_intent_json.length <= 2_000_000
    ) {
      try {
        const parsed = JSON.parse(rawEnvelope.canonical_intent_json);
        if (isRecord(parsed)) {
          intentRecord = parsed;
        }
      } catch {
        intentRecord = null;
      }
    }
    const freqSource = intentRecord ?? rawEnvelope;
    frequencies = uniqueStrings(
      Array.isArray(freqSource.selected_frequencies)
        ? freqSource.selected_frequencies.map(normalizeFrequencyToken)
        : freqSource.selected_frequency != null
          ? [normalizeFrequencyToken(freqSource.selected_frequency)]
          : [],
    );
    polarizations = uniqueStrings(
      Array.isArray(freqSource.selected_polarizations)
        ? freqSource.selected_polarizations.map((v) => String(v ?? "").trim())
        : [],
    );
  }

  if (frequencies.length === 0 && Array.isArray(meta?.subset_frequencies)) {
    frequencies = uniqueStrings(meta.subset_frequencies.map(normalizeFrequencyToken));
  }
  if (polarizations.length === 0 && Array.isArray(meta?.subset_polarizations)) {
    polarizations = uniqueStrings(meta.subset_polarizations.map((v) => String(v ?? "").trim()));
  }
  if (polarizations.length === 0 && Array.isArray(meta?.subset_datasets)) {
    layers = uniqueStrings(meta.subset_datasets.map(normalizeSubsetLayerToken));
  }
  return { frequencies, polarizations, layers };
}

function summarizeNisarSubset(
  task: NisarTaskClassificationInput,
  loadedContext?: unknown,
): string | null {
  const { items, loadedMeta, loadedEnvelope } = collectTaskScienceItems(task, loadedContext);
  if (!isNisarSubsetTaskIndicators(task, items)) return null;

  const freqEntries: string[] = [];
  const polEntries: string[] = [];
  const layerEntries: string[] = [];

  for (const item of items) {
    const meta = isRecord(item.metadata) ? item.metadata : null;
    const envelope = meta?.nisar_subset_prepared_intent_v2_envelope;
    const parsed = extractSubsetParamsFromRecord(meta, envelope);
    if (parsed.frequencies.length > 0) {
      freqEntries.push(parsed.frequencies.join("+"));
    }
    if (parsed.polarizations.length > 0) {
      polEntries.push(parsed.polarizations.join("+"));
    } else if (parsed.layers.length > 0) {
      const allPols = parsed.layers.every((layer) => /^(HH|HV|VH|VV|RH|RV|LH|LV)$/i.test(layer));
      if (allPols) {
        polEntries.push(
          uniqueStrings(parsed.layers.map((layer) => layer.toUpperCase())).join("+"),
        );
      } else {
        layerEntries.push(...parsed.layers);
      }
    }
  }

  // Fallback for direct envelope/meta calls without items
  if (freqEntries.length === 0 && polEntries.length === 0 && layerEntries.length === 0) {
    const parsed = extractSubsetParamsFromRecord(loadedMeta, loadedEnvelope);
    if (parsed.frequencies.length > 0) freqEntries.push(parsed.frequencies.join("+"));
    if (parsed.polarizations.length > 0) {
      polEntries.push(parsed.polarizations.join("+"));
    } else if (parsed.layers.length > 0) {
      const allPols = parsed.layers.every((layer) => /^(HH|HV|VH|VV|RH|RV|LH|LV)$/i.test(layer));
      if (allPols) {
        polEntries.push(uniqueStrings(parsed.layers.map((layer) => layer.toUpperCase())).join("+"));
      } else {
        layerEntries.push(...parsed.layers);
      }
    }
  }

  const parts: string[] = [];
  const freqSummary = compactJoinValues(freqEntries, 3, "/");
  if (freqSummary) {
    parts.push(t("downloads.row.subsetParamBand", { value: freqSummary }));
  }
  const polSummary = compactJoinValues(polEntries, 3, "/");
  if (polSummary) {
    parts.push(t("downloads.row.subsetParamPolarization", { value: polSummary }));
  } else {
    const layerSummary = compactJoinValues(layerEntries, 3, ", ");
    if (layerSummary) {
      parts.push(t("downloads.row.subsetParamLayers", { value: layerSummary }));
    }
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

const NISAR_POL_2CHAR_MAP: Readonly<Record<string, readonly string[]>> = {
  DH: ["HH", "HV"],
  DV: ["VV", "VH"],
  SH: ["HH"],
  SV: ["VV"],
  QP: ["HH", "HV", "VH", "VV"],
  CR: ["RH", "RV"],
  CL: ["LH", "LV"],
  NA: [],
};
function decodeNisarPolCode(rawCode: string): { freq: string | null; pol: string | null } {
  const code = rawCode.trim().toUpperCase();
  if (code.length === 4) {
    const p1 = code.slice(0, 2);
    const p2 = code.slice(2, 4);
    const list1 = NISAR_POL_2CHAR_MAP[p1];
    const list2 = NISAR_POL_2CHAR_MAP[p2];
    if (list1 && list2 && (p1 !== "NA" || p2 !== "NA")) {
      const freq =
        p1 !== "NA" && p2 !== "NA"
          ? "A+B"
          : p1 !== "NA"
            ? "A"
            : "B";
      const orderedPols = uniqueStrings([...list1, ...list2]);
      return {
        freq,
        pol: orderedPols.length > 0 ? orderedPols.join("+") : null,
      };
    }
  }
  if (code.length === 2 && NISAR_POL_2CHAR_MAP[code] && code !== "NA") {
    return {
      freq: null,
      pol: NISAR_POL_2CHAR_MAP[code].join("+"),
    };
  }
  return { freq: null, pol: null };
}

function parseNisarGranuleFilename(raw: string): {
  freq: string | null;
  pol: string | null;
  orbit: "ascending" | "descending" | null;
  track: string | null;
} {
  const text = raw.trim();
  if (!text) return { freq: null, pol: null, orbit: null, track: null };

  const fullMatch =
    /(?:^|[^A-Z0-9])NISAR_[LS][12]_[A-Z0-9]{2}_(?:RSLC|GSLC|GCOV|GUNW|GOFF|RIFG|RUNW|ROFF|SME2)_(\d{3})_(\d{3})_([AD])_(\d{3})_(\d{4})_([A-Z]{4})(?:_|\.|$)/i.exec(
      text,
    );
  if (fullMatch) {
    const track = positiveIntString(fullMatch[2]);
    const orbit = normalizeOrbitDir(fullMatch[3]);
    const decoded = decodeNisarPolCode(fullMatch[6]!);
    return {
      freq: decoded.freq,
      pol: decoded.pol,
      orbit,
      track,
    };
  }

  const pairMatch =
    /(?:^|[^A-Z0-9])NISAR_[LS][12]_[A-Z0-9]{2}_(?:GUNW|GOFF|RIFG|RUNW|ROFF)_(\d{3})_(\d{3})_([AD])_(\d{3})_(\d{3})(?:_|\.|$)/i.exec(
      text,
    );
  if (pairMatch) {
    return {
      freq: null,
      pol: null,
      orbit: normalizeOrbitDir(pairMatch[3]),
      track: positiveIntString(pairMatch[4]),
    };
  }

  const pol4Match =
    /_((?:DH|DV|SH|SV|QP|CR|CL)(?:DH|DV|SH|SV|QP|CR|CL|NA)|NA(?:DH|DV|SH|SV|QP|CR|CL))(?:_|\.|$)/i.exec(
      text,
    );
  const decoded = pol4Match ? decodeNisarPolCode(pol4Match[1]!) : { freq: null, pol: null };
  return {
    freq: decoded.freq,
    pol: decoded.pol,
    orbit: null,
    track: null,
  };
}

function normalizePolListString(raw: unknown): string | null {
  if (Array.isArray(raw)) {
    const tokens = uniqueStrings(
      raw.flatMap((entry) =>
        typeof entry === "string"
          ? entry.split(/[\s,+/]+/).map((t) => t.trim().toUpperCase()).filter(Boolean)
          : [],
      ),
    );
    return tokens.length > 0 ? tokens.join("+") : null;
  }
  if (typeof raw === "string") {
    const trimmed = raw.trim().toUpperCase();
    if (!trimmed) return null;
    const decoded = decodeNisarPolCode(trimmed);
    if (decoded.pol) return decoded.pol;
    const tokens = uniqueStrings(
      trimmed.split(/[\s,+/]+/).map((t) => t.trim()).filter(Boolean),
    );
    return tokens.length > 0 ? tokens.join("+") : null;
  }
  return null;
}

function summarizeNisarFullScene(
  task: NisarTaskClassificationInput,
  items: readonly NisarHierarchyItemInput[],
): string | null {
  const freqs: string[] = [];
  const pols: string[] = [];
  const orbits: string[] = [];
  const tracks: string[] = [];

  const processItem = (
    meta: Record<string, unknown> | null,
    texts: readonly string[],
  ) => {
    const props = isRecord(meta?.properties) ? meta.properties : null;
    let parsedFile: ReturnType<typeof parseNisarGranuleFilename> = {
      freq: null,
      pol: null,
      orbit: null,
      track: null,
    };
    for (const candidate of texts) {
      const next = parseNisarGranuleFilename(candidate);
      parsedFile = {
        freq: parsedFile.freq ?? next.freq,
        pol: parsedFile.pol ?? next.pol,
        orbit: parsedFile.orbit ?? next.orbit,
        track: parsedFile.track ?? next.track,
      };
    }

    const freqA = stringValue(meta?.frequency_a_polarization) ?? stringValue(props?.frequency_a_polarization);
    const freqB = stringValue(meta?.frequency_b_polarization) ?? stringValue(props?.frequency_b_polarization);
    const metaFreqList =
      (Array.isArray(meta?.frequencies) ? meta.frequencies : null) ??
      (Array.isArray(props?.frequencies) ? props.frequencies : null) ??
      (meta?.frequency != null ? [meta.frequency] : null) ??
      (props?.frequency != null ? [props.frequency] : null);
    let itemFreq: string | null = null;
    if (metaFreqList) {
      const norm = uniqueStrings(metaFreqList.map(normalizeFrequencyToken));
      if (norm.length > 0) itemFreq = norm.join("+");
    } else if (freqA || freqB) {
      itemFreq = freqA && freqB ? "A+B" : freqA ? "A" : "B";
    } else {
      itemFreq = parsedFile.freq;
    }
    if (itemFreq) freqs.push(itemFreq);

    let itemPol: string | null = null;
    if (freqA || freqB) {
      const polTokens = uniqueStrings(
        [freqA, freqB].flatMap((entry) =>
          entry ? entry.split(/[\s,+/]+/).map((p) => p.trim().toUpperCase()).filter(Boolean) : [],
        ),
      );
      itemPol = polTokens.join("+") || null;
    }
    if (!itemPol) {
      itemPol =
        normalizePolListString(meta?.polarizations) ??
        normalizePolListString(props?.polarizations) ??
        parsedFile.pol ??
        normalizePolListString(meta?.polarization) ??
        normalizePolListString(props?.polarization) ??
        normalizePolListString(props?.Polarization);
    }
    if (itemPol) pols.push(itemPol);

    const orbitDir =
      normalizeOrbitDir(meta?.flight_direction) ??
      normalizeOrbitDir(meta?.orbit_direction) ??
      normalizeOrbitDir(props?.flight_direction) ??
      normalizeOrbitDir(props?.orbit_direction) ??
      normalizeOrbitDir(props?.Node) ??
      normalizeOrbitDir(props?.node) ??
      parsedFile.orbit;
    if (orbitDir) orbits.push(formatOrbitLabel(orbitDir));

    const track =
      positiveIntString(meta?.relative_orbit) ??
      positiveIntString(meta?.track) ??
      positiveIntString(props?.relative_orbit) ??
      positiveIntString(props?.track) ??
      positiveIntString(props?.Track) ??
      parsedFile.track;
    if (track) tracks.push(track);
  };

  for (const item of items) {
    processItem(isRecord(item.metadata) ? item.metadata : null, itemTextCandidates(item));
  }
  for (const sceneId of task.scene_ids ?? []) {
    if (sceneId && sceneId.trim()) {
      processItem(null, [sceneId.trim()]);
    }
  }
  if (
    freqs.length === 0 &&
    pols.length === 0 &&
    orbits.length === 0 &&
    tracks.length === 0 &&
    task.name
  ) {
    processItem(null, [task.name]);
  }

  const parts: string[] = [];
  const freqSummary = compactJoinValues(freqs, 3, "/");
  if (freqSummary) parts.push(t("downloads.row.subsetParamBand", { value: freqSummary }));
  const polSummary = compactJoinValues(pols, 3, "/");
  if (polSummary) parts.push(t("downloads.row.subsetParamPolarization", { value: polSummary }));
  const orbitSummary = compactJoinValues(orbits, 3, "/");
  if (orbitSummary) parts.push(orbitSummary);
  const trackSummary = compactJoinValues(tracks, 3, "/");
  if (trackSummary) parts.push(t("downloads.row.scienceTrack", { value: trackSummary }));

  return parts.length > 0 ? parts.join(" · ") : null;
}

const S1_FILENAME_POL_MAP: Readonly<Record<string, string>> = {
  DV: "VV+VH",
  DH: "HH+HV",
  SV: "VV",
  SH: "HH",
};

function parseOtherSarFilename(raw: string): {
  mode: string | null;
  subswath: string | null;
  pol: string | null;
  track: string | null;
} {
  const text = raw.trim();
  if (!text) return { mode: null, subswath: null, pol: null, track: null };

  const s1Match =
    /(?:^|[^A-Z0-9])S1[ABCD]_(IW|EW|SM|WV|S[1-6])_(?:SLC|GRD[HM]?|RAW|OCN)__?(?:[012][SA])(DH|DV|SH|SV)(?:_|\.|$)/i.exec(
      text,
    );
  if (s1Match) {
    return {
      mode: s1Match[1]!.toUpperCase(),
      subswath: null,
      pol: S1_FILENAME_POL_MAP[s1Match[2]!.toUpperCase()] ?? null,
      track: null,
    };
  }

  const burstMatch =
    /(?:^|[^A-Z0-9])S1_\d+_((?:IW|EW)[1-5])_\d{8}T\d{6}_(VV|VH|HH|HV)(?:_|-|$)/i.exec(text);
  if (burstMatch) {
    const swath = burstMatch[1]!.toUpperCase();
    return {
      mode: swath.slice(0, 2),
      subswath: swath,
      pol: burstMatch[2]!.toUpperCase(),
      track: null,
    };
  }

  const operaTrackMatch = /OPERA_L\d_[^_]+_T(\d{3})[-_]/i.exec(text);
  const swathMatch = /(?:^|[_-])((?:IW|EW)[1-5])(?:[_.-]|$)/i.exec(text);
  const swath = swathMatch ? swathMatch[1]!.toUpperCase() : null;
  return {
    mode: swath ? swath.slice(0, 2) : null,
    subswath: swath,
    pol: null,
    track: operaTrackMatch ? positiveIntString(operaTrackMatch[1]) : null,
  };
}

function summarizeOtherSar(
  task: NisarTaskClassificationInput,
  items: readonly NisarHierarchyItemInput[],
): string | null {
  const modes: string[] = [];
  const subswaths: string[] = [];
  const pols: string[] = [];
  const orbits: string[] = [];
  const tracks: string[] = [];

  const processItem = (
    meta: Record<string, unknown> | null,
    texts: readonly string[],
  ) => {
    const props = isRecord(meta?.properties) ? meta.properties : null;
    const burst = isRecord(meta?.burst) ? meta.burst : isRecord(props?.burst) ? props.burst : null;
    let parsedFile: ReturnType<typeof parseOtherSarFilename> = {
      mode: null,
      subswath: null,
      pol: null,
      track: null,
    };
    for (const candidate of texts) {
      const next = parseOtherSarFilename(candidate);
      parsedFile = {
        mode: parsedFile.mode ?? next.mode,
        subswath: parsedFile.subswath ?? next.subswath,
        pol: parsedFile.pol ?? next.pol,
        track: parsedFile.track ?? next.track,
      };
    }

    const mode =
      stringValue(meta?.beam_mode) ??
      stringValue(props?.beam_mode) ??
      stringValue(props?.beamMode) ??
      stringValue(props?.beamModeType) ??
      stringValue(props?.mode) ??
      stringValue(props?.Mode) ??
      stringValue(props?.operational_mode) ??
      parsedFile.mode;
    if (mode) modes.push(mode.toUpperCase());

    const subswath =
      stringValue(meta?.subswath) ??
      stringValue(meta?.beam_swath) ??
      stringValue(props?.subswath) ??
      stringValue(props?.beam_swath) ??
      stringValue(props?.beamSwath) ??
      stringValue(burst?.subswath) ??
      parsedFile.subswath;
    if (subswath) subswaths.push(subswath.toUpperCase());

    const pol =
      normalizePolListString(meta?.polarizations) ??
      normalizePolListString(props?.polarizations) ??
      normalizePolListString(props?.["sar:polarizations"]) ??
      normalizePolListString(meta?.polarization) ??
      normalizePolListString(props?.polarization) ??
      normalizePolListString(props?.Polarization) ??
      parsedFile.pol;
    if (pol) pols.push(pol);

    const orbit =
      normalizeOrbitDir(meta?.flight_direction) ??
      normalizeOrbitDir(meta?.orbit_direction) ??
      normalizeOrbitDir(props?.flight_direction) ??
      normalizeOrbitDir(props?.orbit_direction) ??
      normalizeOrbitDir(props?.ascendingDescending) ??
      normalizeOrbitDir(props?.Node) ??
      normalizeOrbitDir(props?.node);
    if (orbit) orbits.push(formatOrbitLabel(orbit));

    const track =
      positiveIntString(meta?.relative_orbit) ??
      positiveIntString(meta?.track) ??
      positiveIntString(meta?.path) ??
      positiveIntString(props?.relative_orbit) ??
      positiveIntString(props?.relativeOrbit) ??
      positiveIntString(props?.relativeOrbitNumber) ??
      positiveIntString(props?.track) ??
      positiveIntString(props?.Track) ??
      positiveIntString(props?.pathNumber) ??
      positiveIntString(props?.path) ??
      parsedFile.track;
    if (track) tracks.push(track);
  };

  for (const item of items) {
    processItem(isRecord(item.metadata) ? item.metadata : null, itemTextCandidates(item));
  }
  for (const sceneId of task.scene_ids ?? []) {
    if (sceneId && sceneId.trim()) {
      processItem(null, [sceneId.trim()]);
    }
  }
  if (
    modes.length === 0 &&
    subswaths.length === 0 &&
    pols.length === 0 &&
    orbits.length === 0 &&
    tracks.length === 0 &&
    task.name
  ) {
    processItem(null, [task.name]);
  }

  const parts: string[] = [];
  const modeSummary = compactJoinValues(modes, 3, "/");
  if (modeSummary) parts.push(t("downloads.row.scienceMode", { value: modeSummary }));
  const subswathSummary = compactJoinValues(subswaths, 3, "/");
  if (subswathSummary) parts.push(t("downloads.row.scienceSubswath", { value: subswathSummary }));
  const polSummary = compactJoinValues(pols, 3, "/");
  if (polSummary) parts.push(t("downloads.row.subsetParamPolarization", { value: polSummary }));
  const orbitSummary = compactJoinValues(orbits, 3, "/");
  if (orbitSummary) parts.push(orbitSummary);
  const trackSummary = compactJoinValues(tracks, 3, "/");
  if (trackSummary) parts.push(t("downloads.row.scienceTrack", { value: trackSummary }));

  return parts.length > 0 ? parts.join(" · ") : null;
}

function normalizeOpticalPlatformToken(raw: string): string | null {
  const value = raw.trim();
  if (!value) return null;
  const s2 = /^(?:SENTINEL[-_\s]?2|S2)([ABC])(?:_|$|\b)/i.exec(value);
  if (s2) return `S2${s2[1]!.toUpperCase()}`;
  const landsatScene = /^L[CETM]0?([45789])_L[12][A-Z]{2}_/i.exec(value);
  if (landsatScene) return `L${landsatScene[1]}`;
  const landsatMeta = /^(?:LANDSAT[-_\s]?|LC0?)([45789])$/i.exec(value);
  if (landsatMeta) return `L${landsatMeta[1]}`;
  const s3 = /^(?:SENTINEL[-_\s]?3|S3)([AB])(?:_|$|\b)/i.exec(value);
  if (s3) return `S3${s3[1]!.toUpperCase()}`;
  const hls = /^HLS\.([LS]30)\./i.exec(value);
  if (hls) return hls[1]!.toUpperCase();
  if (/^ENMAP/i.test(value)) return "EnMAP";
  if (/^EMIT/i.test(value)) return "EMIT";
  if (/^ECOSTRESS/i.test(value)) return "ECOSTRESS";
  return null;
}

function isSingleBandOpticalFilename(raw: string): boolean {
  const value = raw.trim();
  return (
    /_(?:B(?:0?[1-9]|1[0-2]|8A)|SCL|AOT|WVP|TCI)(?:_\d+m)?\.(?:jp2|tif{1,2})$/i.test(value) ||
    /_(?:SR_B[1-7]|ST_B10|QA_PIXEL|QA_RADSAT|SR_QA_AEROSOL)\.(?:tif{1,2})$/i.test(value) ||
    /\.(?:B(?:0?[1-9]|1[0-2]|8A)|SR_B[1-7]|ST_B10)\.(?:jp2|tif{1,2})$/i.test(value)
  );
}

function extractOpticalBandFromFilename(raw: string): string | null {
  const text = raw.trim();
  if (!text) return null;
  const lsBand = /(?:^|[_./])(SR_B[1-7]|ST_B10|QA_PIXEL|QA_RADSAT|SR_QA_AEROSOL)\.(?:tif{1,2})$/i.exec(text);
  if (lsBand) return lsBand[1]!.toUpperCase();
  const s2Band = /(?:^|[_./])(B(?:0?[1-9]|1[0-2]|8A)|SCL|AOT|WVP|TCI)(?:_\d+m)?\.(?:jp2|tif{1,2})$/i.exec(text);
  if (s2Band) return s2Band[1]!.toUpperCase();
  return null;
}

function hasFullOpticalProductFilename(raw: string): boolean {
  const value = raw.trim();
  if (!value || isSingleBandOpticalFilename(value)) return false;
  const isArchiveOrBareGranule =
    /\.(?:SAFE(?:\.zip)?|zip|tar(?:\.gz)?|tgz)$/i.test(value) ||
    !/\.[a-z0-9]{2,5}$/i.test(value);
  if (!isArchiveOrBareGranule) return false;
  return (
    /^S2[ABC]_MSI(L1C|L2A)_/i.test(value) ||
    /^L[CETM]0?[45789]_L[12][A-Z]{2}_/i.test(value) ||
    /^S3[AB]_(OL|SL|SY)_/i.test(value) ||
    /^HLS\.[LS]30\./i.test(value) ||
    /^ENMAP\d*/i.test(value) ||
    /^EMIT_L2A_/i.test(value)
  );
}

function extractBandKeys(raw: unknown): string[] {
  if (Array.isArray(raw)) {
    return raw
      .map((entry) => (typeof entry === "string" ? entry.trim() : ""))
      .filter((entry) => Boolean(entry) && !CLOUD_COVER_TOKEN_RE.test(entry));
  }
  if (typeof raw === "string" && raw.trim()) {
    return raw
      .split(/[\s,/]+/)
      .map((entry) => entry.trim())
      .filter((entry) => Boolean(entry) && !CLOUD_COVER_TOKEN_RE.test(entry));
  }
  return [];
}

function summarizeOptical(
  task: NisarTaskClassificationInput,
  items: readonly NisarHierarchyItemInput[],
): string | null {
  // CRITICAL: Never read or display cloud cover (cloud_cover / eo:cloud_cover / cloud_cover_lte) on task cards.
  const platforms: string[] = [];
  const bands: string[] = [];
  let hasFullProductEvidence = false;

  const isBandDeliveryTask =
    task.task_type === "sentinel2_band_subset" ||
    task.items_unit === "files" ||
    /-(?:bands|assets)-(?:batch-)?/i.test(task.batch_id || "");

  const frozen = isRecord(task.frozen_search_params) ? task.frozen_search_params : null;
  if (frozen) {
    bands.push(
      ...extractBandKeys(frozen.selected_bands),
      ...extractBandKeys(frozen.asset_keys),
      ...extractBandKeys(frozen.delivery_band_keys),
    );
  }

  for (const item of items) {
    const meta = isRecord(item.metadata) ? item.metadata : null;
    const props = isRecord(meta?.properties) ? meta.properties : null;
    const payload = isRecord(item.payload) ? item.payload : null;
    const s2Spec = isRecord(payload?.sentinel2_l1c_band_spec) ? payload.sentinel2_l1c_band_spec : null;

    const itemBands = [
      ...extractBandKeys(meta?.delivery_asset_key),
      ...extractBandKeys(s2Spec?.band_key),
      ...extractBandKeys(payload?.band_key),
      ...extractBandKeys(meta?.selected_bands),
      ...extractBandKeys(meta?.bands),
      ...extractBandKeys(meta?.band_keys),
      ...extractBandKeys(meta?.delivery_band_keys),
      ...extractBandKeys(meta?.asset_keys),
    ];
    bands.push(...itemBands);

    const metaPlatform =
      stringValue(meta?.platform) ??
      stringValue(meta?.spacecraft) ??
      stringValue(props?.platform) ??
      stringValue(props?.spacecraft);
    if (metaPlatform) {
      const normalized = normalizeOpticalPlatformToken(metaPlatform);
      if (normalized) platforms.push(normalized);
    }

    if (
      meta?.full_product === true ||
      meta?.delivery_kind === "landsat_c2_l2_bundle_batch"
    ) {
      hasFullProductEvidence = true;
    }

    for (const text of itemTextCandidates(item)) {
      const fromText = normalizeOpticalPlatformToken(text);
      if (fromText) platforms.push(fromText);
      if (hasFullOpticalProductFilename(text)) {
        hasFullProductEvidence = true;
      }
      if (itemBands.length === 0) {
        const filenameBand = extractOpticalBandFromFilename(text);
        if (filenameBand) bands.push(filenameBand);
      }
    }
  }

  for (const sceneId of task.scene_ids ?? []) {
    if (!sceneId || !sceneId.trim()) continue;
    const trimmed = sceneId.trim();
    const fromId = normalizeOpticalPlatformToken(trimmed);
    if (fromId) platforms.push(fromId);
    if (hasFullOpticalProductFilename(trimmed)) {
      hasFullProductEvidence = true;
    }
    const filenameBand = extractOpticalBandFromFilename(trimmed);
    if (filenameBand) bands.push(filenameBand);
  }

  const parts: string[] = [];
  const platformSummary = compactJoinValues(platforms, 3, "/");
  if (platformSummary) {
    parts.push(t("downloads.row.sciencePlatform", { value: platformSummary }));
  }

  const bandSummary = compactJoinValues(bands, 4, "/");
  if (bandSummary) {
    parts.push(t("downloads.row.scienceBands", { value: bandSummary }));
  } else if (!isBandDeliveryTask && hasFullProductEvidence) {
    parts.push(t("downloads.row.scienceFullBands"));
  }

  return parts.length > 0 ? parts.join(" · ") : null;
}

const DEM_RESOLUTION_MAP: Readonly<Record<string, string>> = {
  COP30: "30m",
  "DEM.COP30.V1": "30m",
  COP90: "90m",
  "DEM.COP90.V1": "90m",
  FABDEM: "30m",
  "DEM.FABDEM.V1": "30m",
  NASADEM: "30m",
  "DEM.NASADEM.V1": "30m",
  SRTMGL1: "30m",
  SRTM_GL1: "30m",
  SRTM_GL1_ELLIPSOIDAL: "30m",
  "DEM.SRTM-GL1.V1": "30m",
  "DEM.SRTM-GL1-ELLIPSOIDAL.V1": "30m",
  SRTMGL3: "90m",
  SRTM_GL3: "90m",
  "DEM.SRTM-GL3.V1": "90m",
  AW3D30: "30m",
  AW3D30_ELLIPSOIDAL: "30m",
  "DEM.AW3D30.V1": "30m",
  "DEM.AW3D30-ELLIPSOIDAL.V1": "30m",
  ASTER_GDEM: "30m",
  ASTER_GDEM_V3: "30m",
  ASTGTM: "30m",
  "DEM.ASTER-GDEM.V3": "30m",
  GEM15: "15m",
  GEM15_DTM: "15m",
  GEM15_DSM: "15m",
  NISAR_DEM: "30m",
  "DEM.NISAR-DEM.V1": "30m",
};

const DEM_NATIVE_ORTHOMETRIC_DATUM_MAP: Readonly<Record<string, string>> = {
  COP30: "EGM2008",
  "DEM.COP30.V1": "EGM2008",
  COP90: "EGM2008",
  "DEM.COP90.V1": "EGM2008",
  FABDEM: "EGM2008",
  "DEM.FABDEM.V1": "EGM2008",
  AW3D30: "EGM2008",
  "DEM.AW3D30.V1": "EGM2008",
  NASADEM: "EGM96",
  "DEM.NASADEM.V1": "EGM96",
  SRTMGL1: "EGM96",
  SRTM_GL1: "EGM96",
  "DEM.SRTM-GL1.V1": "EGM96",
  SRTMGL3: "EGM96",
  SRTM_GL3: "EGM96",
  "DEM.SRTM-GL3.V1": "EGM96",
  ASTER_GDEM: "EGM96",
  ASTER_GDEM_V3: "EGM96",
  ASTGTM: "EGM96",
  "DEM.ASTER-GDEM.V3": "EGM96",
};

function summarizeDem(
  task: NisarTaskClassificationInput,
  items: readonly NisarHierarchyItemInput[],
): string | null {
  const datasetUpper = (task.dataset || "").trim().toUpperCase();
  const sourceProvUpper = (task.source_provider_id || "").trim().toUpperCase();
  const frozen = isRecord(task.frozen_search_params) ? task.frozen_search_params : null;
  const frozenSnap = isRecord(frozen?.frozen_dem_snapshot) ? frozen.frozen_dem_snapshot : null;

  const taskResolution: string | null =
    DEM_RESOLUTION_MAP[datasetUpper] ?? DEM_RESOLUTION_MAP[sourceProvUpper] ?? null;
  const itemResolutions: string[] = [];
  let datumLabel: string | null = null;
  const formats: string[] = [];

  if (
    datasetUpper.includes("ELLIPSOIDAL") ||
    sourceProvUpper.includes("ELLIPSOIDAL")
  ) {
    datumLabel = t("downloads.row.scienceDatumWgs84");
  }

  let explicitRawOnly = false;
  let explicitOrthometricDatum: string | null = null;
  let hasEllipsoidDeliverable = false;
  let hasSarscapeDeliverable = false;
  let hasGeoTiffDeliverable = false;

  const inspectRecord = (rec: Record<string, unknown> | null) => {
    if (!rec) return;
    if (typeof rec.resolution_m === "number" && Number.isFinite(rec.resolution_m) && rec.resolution_m > 0) {
      itemResolutions.push(`${rec.resolution_m}m`);
    } else if (typeof rec.dataset === "string") {
      const mappedRes = DEM_RESOLUTION_MAP[rec.dataset.trim().toUpperCase()];
      if (mappedRes) itemResolutions.push(mappedRes);
    }

    const targetDatum = stringValue(rec.target_vertical_datum)?.toUpperCase() ?? null;
    const sourceDatum = stringValue(rec.source_vertical_datum)?.toUpperCase() ?? null;
    if (targetDatum === "WGS84_ELLIPSOID" || targetDatum === "WGS84") {
      datumLabel = t("downloads.row.scienceDatumWgs84");
    } else if (targetDatum === "EGM2008" || targetDatum === "EGM96") {
      explicitOrthometricDatum = targetDatum;
    }

    const convertFlag =
      typeof rec.convert_to_wgs84_ellipsoid === "boolean"
        ? rec.convert_to_wgs84_ellipsoid
        : typeof rec.dem_convert_to_wgs84_ellipsoid === "boolean"
          ? rec.dem_convert_to_wgs84_ellipsoid
          : typeof rec.auto_convert_ellipsoid === "boolean"
            ? rec.auto_convert_ellipsoid
            : typeof rec.convertToWgs84Ellipsoid === "boolean"
              ? rec.convertToWgs84Ellipsoid
              : null;
    const sarscapeFlag =
      typeof rec.export_sarscape === "boolean"
        ? rec.export_sarscape
        : typeof rec.dem_export_sarscape === "boolean"
          ? rec.dem_export_sarscape
          : typeof rec.exportSarscape === "boolean"
            ? rec.exportSarscape
            : null;

    if (convertFlag === true || sarscapeFlag === true) {
      datumLabel = t("downloads.row.scienceDatumWgs84");
    } else if (convertFlag === false && sarscapeFlag === false) {
      explicitRawOnly = true;
      if (!explicitOrthometricDatum && (sourceDatum === "EGM2008" || sourceDatum === "EGM96")) {
        explicitOrthometricDatum = sourceDatum;
      }
    }

    const outputMode = stringValue(rec.output_mode)?.toLowerCase();
    if (outputMode === "sarscape") {
      hasGeoTiffDeliverable = true;
      hasSarscapeDeliverable = true;
      datumLabel = t("downloads.row.scienceDatumWgs84");
    } else if (outputMode === "ellipsoid") {
      hasGeoTiffDeliverable = true;
      datumLabel = t("downloads.row.scienceDatumWgs84");
    } else if (outputMode === "raw") {
      hasGeoTiffDeliverable = true;
    }
    if (sarscapeFlag === true) {
      hasGeoTiffDeliverable = true;
      hasSarscapeDeliverable = true;
    } else if (convertFlag === true) {
      hasGeoTiffDeliverable = true;
    }

    if (Array.isArray(rec.output_formats)) {
      for (const fmt of rec.output_formats) {
        if (typeof fmt === "string" && fmt.trim()) formats.push(fmt.trim());
      }
    } else if (typeof rec.output_format === "string" && rec.output_format.trim()) {
      formats.push(rec.output_format.trim());
    }

    if (Array.isArray(rec.dem_deliverables)) {
      for (const d of rec.dem_deliverables) {
        if (!isRecord(d)) continue;
        const role = stringValue(d.role)?.toLowerCase() ?? "";
        const path = stringValue(d.path)?.toLowerCase() ?? "";
        if (role === "ellipsoid_dem") {
          hasEllipsoidDeliverable = true;
          hasGeoTiffDeliverable = true;
        } else if (role === "sarscape_dem" || role === "sarscape_hdr" || role === "sarscape_sml") {
          hasSarscapeDeliverable = true;
        } else if (role === "raw_dem" || path.endsWith(".tif") || path.endsWith(".tiff")) {
          hasGeoTiffDeliverable = true;
        }
      }
    }
  };

  inspectRecord(frozen);
  inspectRecord(frozenSnap);
  for (const item of items) {
    inspectRecord(isRecord(item.metadata) ? item.metadata : null);
    inspectRecord(isRecord(item.payload) ? item.payload : null);
    const itemDeliverables = (item as { dem_deliverables?: unknown }).dem_deliverables;
    if (Array.isArray(itemDeliverables)) {
      inspectRecord({ dem_deliverables: itemDeliverables });
    }
  }

  if (hasEllipsoidDeliverable || hasSarscapeDeliverable) {
    datumLabel = t("downloads.row.scienceDatumWgs84");
  } else if (!datumLabel) {
    const inferredOrthometric =
      explicitOrthometricDatum ??
      (explicitRawOnly || hasGeoTiffDeliverable
        ? DEM_NATIVE_ORTHOMETRIC_DATUM_MAP[datasetUpper] ??
          DEM_NATIVE_ORTHOMETRIC_DATUM_MAP[sourceProvUpper] ??
          null
        : null);
    if (inferredOrthometric) {
      datumLabel = t("downloads.row.scienceDatumOrthometric", { datum: inferredOrthometric });
    }
  }

  if (hasGeoTiffDeliverable) formats.push("GeoTIFF");
  if (hasSarscapeDeliverable) formats.push("SARscape");

  const resolutionSummary = compactJoinValues(
    itemResolutions.length > 0 ? itemResolutions : taskResolution ? [taskResolution] : [],
    3,
    "/",
  );
  const parts: string[] = [];
  if (resolutionSummary) parts.push(resolutionSummary);
  if (datumLabel) parts.push(datumLabel);
  const formatSummary = compactJoinValues(formats, 3, "/");
  if (formatSummary) parts.push(formatSummary);

  return parts.length > 0 ? parts.join(" · ") : null;
}

function formatUtcString(hour: unknown, minute: unknown, rawUtc: unknown): string | null {
  if (typeof hour === "number" && Number.isInteger(hour) && hour >= 0 && hour <= 23) {
    const min =
      typeof minute === "number" && Number.isInteger(minute) && minute >= 0 && minute <= 59
        ? minute
        : 0;
    return `${String(hour).padStart(2, "0")}:${String(min).padStart(2, "0")} UTC`;
  }
  if (typeof rawUtc === "string" && rawUtc.trim()) {
    const trimmed = rawUtc.trim();
    return /utc/i.test(trimmed) ? trimmed : `${trimmed} UTC`;
  }
  return null;
}

function summarizeAtmosphere(
  task: NisarTaskClassificationInput,
  items: readonly NisarHierarchyItemInput[],
  typeKey: string,
): string | null {
  const isGacos =
    typeKey === "GACOS" ||
    (task.source_provider_id || "").toLowerCase().includes("gacos") ||
    (task.provider || "").toLowerCase().includes("gacos") ||
    (task.dataset || "").toLowerCase().includes("gacos");

  const frozen = isRecord(task.frozen_search_params) ? task.frozen_search_params : null;
  const utcs: string[] = [];
  const formats: string[] = [];
  const variables: string[] = [];
  const dates: string[] = [];

  const collectDates = (raw: unknown) => {
    if (!Array.isArray(raw)) return;
    for (const entry of raw) {
      if (typeof entry === "string" && /^\d{4}-\d{2}-\d{2}$/.test(entry.trim())) {
        dates.push(entry.trim());
      }
    }
  };

  if (frozen) {
    const u = formatUtcString(frozen.utc_hour ?? frozen.hour, frozen.minute, frozen.utc);
    if (u) utcs.push(u);
    collectDates(frozen.dates);
    if (Array.isArray(frozen.variables) || Array.isArray(frozen.selected_variables)) {
      const rawVars = (frozen.variables ?? frozen.selected_variables) as unknown[];
      for (const v of rawVars) {
        if (typeof v === "string" && v.trim() && !CLOUD_COVER_TOKEN_RE.test(v)) {
          variables.push(v.trim());
        }
      }
    }
  }

  for (const item of items) {
    const meta = isRecord(item.metadata) ? item.metadata : null;
    const payload = isRecord(item.payload) ? item.payload : null;
    for (const rec of [payload, meta]) {
      if (!rec) continue;
      const u = formatUtcString(rec.hour ?? rec.utc_hour, rec.minute, rec.utc);
      if (u) utcs.push(u);
      const rawFmt =
        stringValue(rec.output_format) ??
        stringValue(rec.format) ??
        stringValue(rec.product_format);
      if (rawFmt) {
        const lower = rawFmt.toLowerCase();
        formats.push(
          lower === "binary"
            ? "Binary (.ztd)"
            : lower === "geotiff"
              ? "GeoTIFF"
              : rawFmt,
        );
      }
      collectDates(rec.dates);
      const varList = rec.variables ?? rec.selected_variables;
      if (Array.isArray(varList)) {
        for (const v of varList) {
          if (typeof v === "string" && v.trim() && !CLOUD_COVER_TOKEN_RE.test(v)) {
            variables.push(v.trim());
          }
        }
      } else if (
        typeof rec.era5_preset === "string" &&
        rec.era5_preset.trim() &&
        !CLOUD_COVER_TOKEN_RE.test(rec.era5_preset)
      ) {
        variables.push(rec.era5_preset.trim());
      }
    }
  }

  for (const sceneId of task.scene_ids ?? []) {
    if (typeof sceneId === "string" && /^\d{4}-\d{2}-\d{2}$/.test(sceneId.trim())) {
      dates.push(sceneId.trim());
    }
  }

  const parts: string[] = [];
  const varSummary = compactJoinValues(variables, 3, "/");
  if (!isGacos && varSummary) {
    parts.push(t("downloads.row.scienceVariables", { value: varSummary }));
  }
  const utcSummary = compactJoinValues(utcs, 3, "/");
  if (utcSummary) parts.push(utcSummary);
  const formatSummary = compactJoinValues(formats, 3, "/");
  if (formatSummary) parts.push(formatSummary);
  const uniqueDateCount = uniqueStrings(dates).length;
  if (uniqueDateCount > 0) {
    parts.push(t("downloads.row.scienceDateCount", { count: uniqueDateCount }));
  }

  return parts.length > 0 ? parts.join(" · ") : null;
}

/**
 * Unified scientific parameter summary (Line 1.5) for Download Center cards across
 * all remote sensing categories (NISAR subset & full-scene, Sentinel-1 & other SAR,
 * Optical without cloud cover, DEM, Atmosphere/GACOS/ERA5), for both single-scene
 * and multi-scene tasks. Extracts ONLY real attributes present in task/item metadata
 * or official canonical scene filenames — never fabricates defaults.
 */
function summarizeSwotFallback(
  task: NisarTaskClassificationInput,
  items: readonly NisarHierarchyItemInput[],
): string | null {
  const modes: string[] = [];
  const passes: string[] = [];

  const processItem = (
    meta: Record<string, unknown> | null,
    texts: readonly string[],
  ) => {
    const props = isRecord(meta?.properties) ? meta.properties : null;
    const explicit =
      stringValue(meta?.product_type) ??
      stringValue(meta?.product_family) ??
      stringValue(meta?.swot_subproduct) ??
      stringValue(meta?.subproduct) ??
      stringValue(props?.product_type) ??
      stringValue(props?.subproduct);
    const explicitRes =
      stringValue(meta?.resolution) ?? stringValue(props?.resolution);
    const candidates = explicit ? [explicit, ...texts] : texts;
    let badge: string | null = null;
    for (const candidate of candidates) {
      const up = candidate.toUpperCase();
      if (
        up.includes("RASTER_100M") ||
        up === "RASTER 100M" ||
        (up.includes("RASTER") && explicitRes === "100m")
      ) {
        badge = "Raster 100m";
        break;
      }
      if (
        up.includes("RASTER_250M") ||
        up === "RASTER 250M" ||
        (up.includes("RASTER") && explicitRes === "250m")
      ) {
        badge = "Raster 250m";
        break;
      }
      if (up.includes("LAKESP")) {
        badge = "LakeSP";
        break;
      }
      if (up.includes("RIVERSP")) {
        badge = "RiverSP";
        break;
      }
      if (up.includes("RASTER")) {
        badge = "Raster";
      }
    }
    if (badge) modes.push(badge);

    let pass =
      positiveIntString(meta?.pass) ??
      positiveIntString(meta?.relative_orbit) ??
      positiveIntString(props?.pass) ??
      positiveIntString(props?.relative_orbit);
    if (!pass) {
      for (const candidate of texts) {
        const match =
          /SWOT_L2_HR_(?:LakeSP|RiverSP)_[^_]+_\d{3}_(\d{3})(?:_|$)/i.exec(candidate) ??
          /SWOT_L2_HR_Raster_\d+m_.*_\d{3}_(\d{3})_\d{3}[A-Z](?:_|$)/i.exec(candidate);
        if (match?.[1]) {
          const parsed = Number.parseInt(match[1], 10);
          if (Number.isInteger(parsed) && parsed > 0) {
            pass = String(parsed);
            break;
          }
        }
      }
    }
    if (pass) passes.push(pass);
  };

  for (const item of items) {
    processItem(isRecord(item.metadata) ? item.metadata : null, itemTextCandidates(item));
  }
  for (const sceneId of task.scene_ids ?? []) {
    if (sceneId && sceneId.trim()) {
      processItem(null, [sceneId.trim()]);
    }
  }
  if (modes.length === 0 && passes.length === 0 && task.name) {
    processItem(null, [task.name]);
  }

  const parts: string[] = [];
  const modeSummary = compactJoinValues(modes, 3, "/");
  if (modeSummary) parts.push(modeSummary);
  const passSummary = compactJoinValues(passes, 3, "/");
  if (passSummary) parts.push(t("downloads.row.sciencePass", { value: passSummary }));
  return parts.length > 0 ? parts.join(" · ") : null;
}

export function taskScienceParamSummary(
  task: NisarTaskClassificationInput | null | undefined,
  loadedContext?: unknown,
): string | null {
  if (!task) return null;

  const auxLower = (task.auxiliary_kind || "").trim().toLowerCase();
  const spLower = (task.source_provider_id || "").trim().toLowerCase();
  const dsLower = (task.dataset || "").trim().toLowerCase();
  const typeKey = taskDataTypeKey(task);
  if (
    auxLower === "aux_poeorb" ||
    auxLower === "aux_resorb" ||
    typeKey === "builtin:precise_orbit" ||
    typeKey === "精密轨道 POEORB" ||
    spLower === "orbit.sentinel-1.poeorb.v1" ||
    spLower === "sentinel1.orbit" ||
    dsLower === "poeorb" ||
    dsLower === "resorb"
  ) {
    return null;
  }

  if (task.card_summary) {
    return summarizeFromCardSummary(task, task.card_summary, typeKey);
  }

  const { items } = collectTaskScienceItems(task, loadedContext);

  if (isNisarRadarTask(task)) {
    if (isNisarSubsetTaskIndicators(task, items)) {
      return summarizeNisarSubset(task, loadedContext);
    }
    return summarizeNisarFullScene(task, items);
  }

  if (task.category === "dem_convert" || typeKey === "DEM 高程" || typeKey === "builtin:dem_convert") {
    return summarizeDem(task, items);
  }

  if (
    typeKey === "GACOS" ||
    typeKey === "ERA5 气象" ||
    typeKey === "NOAA 气象" ||
    typeKey === "Sentinel-5P" ||
    classifyTaskDomain(task).domain === "atmospheric_correction"
  ) {
    return summarizeAtmosphere(task, items, typeKey);
  }

  const domain = classifyTaskDomain(task).domain;
  if (
    domain === "optical_imagery" ||
    typeKey === "Landsat" ||
    typeKey === "HLS" ||
    typeKey === "Sentinel-2" ||
    typeKey === "Sentinel-3" ||
    typeKey === "LISS-4" ||
    typeKey === "IRS-1A" ||
    typeKey === "DLR EnMAP" ||
    typeKey === "NASA EMIT" ||
    typeKey === "ECOSTRESS" ||
    typeKey === "MODIS NDVI" ||
    typeKey === "NASA 黑夜灯光" ||
    typeKey === "ESA WorldCover" ||
    typeKey === "JRC 地表水"
  ) {
    return summarizeOptical(task, items);
  }

  if (typeKey === "SWOT") {
    return summarizeSwotFallback(task, items);
  }

  if (
    domain === "sar_imagery" ||
    typeKey.startsWith("Sentinel-1") ||
    typeKey === "OPERA RTC-S1" ||
    typeKey === "MPC Sentinel-1 RTC" ||
    typeKey === "ALOS-2" ||
    typeKey === "ALOS PALSAR" ||
    typeKey === "EOS-04 L2B" ||
    typeKey === "EOS-04 土壤湿度" ||
    typeKey === "SAR 影像"
  ) {
    return summarizeOtherSar(task, items);
  }

  return null;
}

/**
 * Sanitized subset parameter summary for Download Center cards: reads the
 * Store-frozen prepared-intent envelope (V2 RSLC) or multi-level subset
 * metadata (frequencies + polarizations/layers) and renders ONLY real
 * parameters without repeating the subset mode badge text.
 * Returns null when the task is not a NISAR subset or has no extra parameters.
 */
export function nisarSubsetPlanSummary(
  task: NisarTaskClassificationInput | null | undefined,
  loadedEnvelopeOrMeta?: unknown,
): string | null {
  if (!task || !isNisarRadarTask(task)) return null;
  return summarizeNisarSubset(task, loadedEnvelopeOrMeta);
}

export type TaskStitchMode = "l2_mosaic" | "rslc_concat" | "s1_burst_safe";

export interface TaskS1SafeDeliverable {
  path: string;
  group_key: string;
  burst_count: number;
  subswaths: string[];
  polarizations: string[];
}

export function extractS1SafeDeliverables(
  items: readonly { item?: { metadata?: Record<string, unknown> | null } | null; metadata?: Record<string, unknown> | null }[],
): TaskS1SafeDeliverable[] {
  const seen = new Set<string>();
  const out: TaskS1SafeDeliverable[] = [];
  for (const entry of items) {
    const meta = (entry.item?.metadata ?? entry.metadata) as Record<string, unknown> | null | undefined;
    const raw = meta?.s1_safe_deliverables;
    if (!Array.isArray(raw)) continue;
    for (const candidate of raw) {
      if (!candidate || typeof candidate !== "object") continue;
      const rec = candidate as Record<string, unknown>;
      const path = typeof rec.path === "string" ? rec.path.trim() : "";
      if (!path || seen.has(path)) continue;
      seen.add(path);
      out.push({
        path,
        group_key: typeof rec.group_key === "string" ? rec.group_key : "",
        burst_count: typeof rec.burst_count === "number" && Number.isFinite(rec.burst_count) ? rec.burst_count : 0,
        subswaths: Array.isArray(rec.subswaths) ? rec.subswaths.filter((v): v is string => typeof v === "string") : [],
        polarizations: Array.isArray(rec.polarizations) ? rec.polarizations.filter((v): v is string => typeof v === "string") : [],
      });
    }
  }
  return out;
}

export interface TaskStitchMeta {
  mode: TaskStitchMode;
  constituentFrames: string[];
  frameSpan: string | null;
  frameCount: number | null;
  sceneCount: number | null;
}

export interface TaskMultiframeFallbackMeta {
  mode: TaskStitchMode;
  code: string | null;
  reason: string;
  frameSpan: string | null;
  constituentFrames: string[];
  fallbackGroupCount: number;
  completedGroupCount: number;
  isMixed: boolean;
}

export interface TaskMultiframeSynthesisSummary {
  hasAnyFallback: boolean;
  hasAnyCompleted: boolean;
  isMixed: boolean;
  fallbackGroupCount: number;
  completedGroupCount: number;
  fallbackMeta: TaskMultiframeFallbackMeta | null;
  completedMode: TaskStitchMode | null;
}

export interface TaskEventLike {
  sequence?: number | null;
  group_id?: string | null;
  item_label?: string | null;
  ok?: boolean | null;
  fallback_separate?: boolean | null;
  warning_kind?: string | null;
  event_type?: string | null;
  event_kind?: string | null;
  type?: string | null;
  kind?: string | null;
  code?: string | null;
  message?: string | null;
  message_zh?: string | null;
  summary?: string | null;
  detail?: string | null;
  payload?: Record<string, unknown> | null;
  data?: Record<string, unknown> | null;
}

const CANONICAL_NISAR_CONCAT_FILE_RE =
  /^NISAR_.*_CONCAT(?:_SUBSET)?(?:-[0-9a-f]{8})?\.h5$/i;
const CANONICAL_NISAR_MOSAIC_FILE_RE =
  /^NISAR_.*_MOSAIC(?:_SUBSET)?(?:-[0-9a-f]{8})?\.h5$/i;
const STITCH_FRAME_SPAN_RE = /(?:^|[_-])F(\d{3})-(\d{3})(?:[_-]|$)/i;
const CANONICAL_NISAR_FRAME_RE =
  /^NISAR_[LS]\d_[A-Z]{2}_[A-Z0-9]{4}_\d{3}_\d{3}_[AD]_(\d{3})(?:_|$)/i;

function readBoolFlag(record: unknown, key: string): boolean {
  if (!record || typeof record !== "object") return false;
  return (record as Record<string, unknown>)[key] === true;
}

function readEnvelopeBoolFlag(meta: Record<string, unknown>, key: string): boolean {
  const envelope = meta.nisar_subset_prepared_intent_v2_envelope;
  if (!envelope || typeof envelope !== "object") return false;
  const envRec = envelope as Record<string, unknown>;
  if (envRec[key] === true) return true;
  if (envRec.intent && typeof envRec.intent === "object") {
    return (envRec.intent as Record<string, unknown>)[key] === true;
  }
  return false;
}

export function hasCanonicalNisarStitchedOutput(
  items: readonly NisarHierarchyItemInput[],
): boolean {
  for (const item of items) {
    const candidates: unknown[] = [item.destination, item.display_name, item.scene_id, item.item_id];
    const meta = item.metadata && typeof item.metadata === "object"
      ? (item.metadata as Record<string, unknown>)
      : null;
    if (meta) {
      candidates.push(
        meta.output_filename,
        meta.delivered_filename,
        meta.filename,
        meta.provider_product_id,
      );
    }
    for (const raw of candidates) {
      if (typeof raw !== "string" || !raw.trim()) continue;
      const base = raw.trim().split(/[\\/]/).pop() ?? "";
      if (
        CANONICAL_NISAR_CONCAT_FILE_RE.test(base) ||
        CANONICAL_NISAR_MOSAIC_FILE_RE.test(base)
      ) {
        return true;
      }
    }
  }
  return false;
}

function isFallbackStatusValue(val: unknown): boolean {
  return typeof val === "string" && val.trim().toLowerCase() === "fallback_separate";
}

function isCompletedMultiframeStatusValue(val: unknown): boolean {
  if (typeof val !== "string") return false;
  const s = val.trim().toLowerCase();
  return (
    s === "rslc_concat_completed" ||
    s === "l2_mosaic_completed" ||
    s === "s1_burst_safe_completed" ||
    s === "completed"
  );
}

function isExplicitCompletedMultiframeCodeValue(val: unknown): boolean {
  if (typeof val !== "string") return false;
  const s = val.trim().toLowerCase();
  return (
    s === "rslc_concat_completed" ||
    s === "l2_mosaic_completed" ||
    s === "s1_burst_safe_completed"
  );
}

const ALLOWLISTED_MULTIFRAME_CODES: ReadonlySet<string> = new Set([
  "NISAR_RSLC_CONCAT_INSUFFICIENT_INPUTS",
  "NISAR_RSLC_CONCAT_UNSUPPORTED_LEVEL",
  "NISAR_RSLC_CONCAT_MIXED_BAND_OR_LEVEL",
  "NISAR_RSLC_CONCAT_PASS_MISMATCH",
  "NISAR_RSLC_CONCAT_NON_CONTIGUOUS_FRAMES",
  "NISAR_RSLC_CONCAT_INCOMPATIBLE_EPOCH",
  "NISAR_RSLC_CONCAT_INCOMPATIBLE_AZIMUTH_SPACING",
  "NISAR_RSLC_CONCAT_INCOMPATIBLE_AZIMUTH_PHASE",
  "NISAR_RSLC_CONCAT_AZIMUTH_GAP",
  "NISAR_RSLC_CONCAT_INCOMPATIBLE_RANGE_GRID",
  "NISAR_RSLC_CONCAT_INCOMPATIBLE_SCHEMA",
  "NISAR_RSLC_CONCAT_INCOMPATIBLE_ORBIT",
  "NISAR_RSLC_CONCAT_LOW_OVERLAP_COHERENCE",
  "NISAR_RSLC_CONCAT_GRID_TOO_LARGE",
  "NISAR_RSLC_CONCAT_UNSAFE_PATH",
  "NISAR_RSLC_CONCAT_VERIFY_FAILED",
  "NISAR_RSLC_CONCAT_IO",
  "NISAR_RSLC_CONCAT_GRID_MISMATCH",
  "NISAR_RSLC_CONCAT_PHASE_MISMATCH",
  "NISAR_RSLC_CONCAT_INCOMPLETE_GROUP",
  "NISAR_RSLC_CONCAT_STORE_UPDATE_FAILED",
  "NISAR_RSLC_CONCAT_FINALIZE_FAILED",
  "NISAR_RSLC_CONCAT_MANIFEST_WRITE_FAILED",
  "NISAR_MOSAIC_INSUFFICIENT_INPUTS",
  "NISAR_MOSAIC_UNSUPPORTED_LEVEL",
  "NISAR_MOSAIC_MIXED_BAND_OR_LEVEL",
  "NISAR_MOSAIC_INCOMPATIBLE_CRS",
  "NISAR_MOSAIC_INCOMPATIBLE_SPACING",
  "NISAR_MOSAIC_INCOMPATIBLE_GRID_PHASE",
  "NISAR_MOSAIC_INVALID_AXIS",
  "NISAR_MOSAIC_GRID_TOO_LARGE",
  "NISAR_MOSAIC_UNSUPPORTED_DTYPE",
  "NISAR_MOSAIC_INSUFFICIENT_GUNW_TIE_POINTS",
  "NISAR_MOSAIC_MISSING_GUNW_QUALITY_LAYER",
  "NISAR_MOSAIC_DISCONNECTED_FRAME",
  "NISAR_MOSAIC_INCONSISTENT_RASTER_SCHEMA",
  "NISAR_MOSAIC_NO_COMMON_GRIDS",
  "NISAR_MOSAIC_UNSAFE_PATH",
  "NISAR_MOSAIC_IO_FAILED",
  "NISAR_L2_MOSAIC_GRID_MISMATCH",
  "NISAR_L2_MOSAIC_CROSS_UTM",
  "NISAR_L2_MOSAIC_INCOMPATIBLE_GRID",
  "NISAR_L2_MOSAIC_LOW_OVERLAP_COHERENCE",
  "NISAR_L2_MOSAIC_INCOMPATIBLE_SCHEMA",
  "NISAR_L2_MOSAIC_IO",
  "NISAR_L2_MOSAIC_VERIFY_FAILED",
  "NISAR_L2_MOSAIC_INCOMPLETE_GROUP",
  "NISAR_L2_MOSAIC_STORE_UPDATE_FAILED",
  "NISAR_MULTIFRAME_MANIFEST_WRITE_FAILED",
  "S1_BURST_SAFE_MISSING_PAIR",
  "S1_BURST_SAFE_GAP",
  "S1_BURST_SAFE_OUTPUT_EXISTS",
  "S1_BURST_SAFE_XML_INVALID",
  "S1_BURST_SAFE_TIFF_INVALID",
  "S1_BURST_SAFE_VERIFY_FAILED",
  "S1_BURST_SAFE_IO",
  "S1_BURST_SAFE_ESD_SINGLE_BURST",
  "S1_BURST_SAFE_ASSEMBLY_FAILED",
]);

export function extractAllowlistedMultiframeCode(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (ALLOWLISTED_MULTIFRAME_CODES.has(trimmed)) {
    return trimmed;
  }
  const tokens = trimmed.split(/[^A-Z0-9_]+/);
  for (const tok of tokens) {
    if (ALLOWLISTED_MULTIFRAME_CODES.has(tok)) {
      return tok;
    }
  }
  return null;
}

/**
 * Maps an allowlisted static multiframe diagnostic code to a localized user-facing reason.
 * Never echoes arbitrary raw text, paths, URLs, or bearer tokens.
 */
export function resolveMultiframeFallbackReason(code: string | null): string {
  if (!code || !ALLOWLISTED_MULTIFRAME_CODES.has(code)) {
    return t("downloads.detail.stitchFallbackReasonGeneric");
  }
  switch (code) {
    case "NISAR_RSLC_CONCAT_GRID_MISMATCH":
    case "NISAR_RSLC_CONCAT_INCOMPATIBLE_RANGE_GRID":
    case "NISAR_L2_MOSAIC_GRID_MISMATCH":
    case "NISAR_L2_MOSAIC_CROSS_UTM":
    case "NISAR_L2_MOSAIC_INCOMPATIBLE_GRID":
    case "NISAR_MOSAIC_INCOMPATIBLE_CRS":
    case "NISAR_MOSAIC_INCOMPATIBLE_SPACING":
    case "NISAR_MOSAIC_INVALID_AXIS":
    case "NISAR_MOSAIC_NO_COMMON_GRIDS":
    case "NISAR_MOSAIC_GRID_TOO_LARGE":
      return t("downloads.detail.stitchFallbackCodeGridMismatch");
    case "NISAR_RSLC_CONCAT_PHASE_MISMATCH":
    case "NISAR_RSLC_CONCAT_INCOMPATIBLE_AZIMUTH_PHASE":
    case "NISAR_RSLC_CONCAT_INCOMPATIBLE_AZIMUTH_SPACING":
    case "NISAR_RSLC_CONCAT_INCOMPATIBLE_EPOCH":
    case "NISAR_RSLC_CONCAT_AZIMUTH_GAP":
    case "NISAR_MOSAIC_INCOMPATIBLE_GRID_PHASE":
      return t("downloads.detail.stitchFallbackCodePhaseMismatch");
    case "NISAR_RSLC_CONCAT_LOW_OVERLAP_COHERENCE":
    case "NISAR_L2_MOSAIC_LOW_OVERLAP_COHERENCE":
    case "NISAR_MOSAIC_INSUFFICIENT_GUNW_TIE_POINTS":
    case "NISAR_MOSAIC_DISCONNECTED_FRAME":
      return t("downloads.detail.stitchFallbackCodeLowCoherence");
    case "NISAR_RSLC_CONCAT_INCOMPATIBLE_ORBIT":
    case "NISAR_RSLC_CONCAT_INCOMPATIBLE_SCHEMA":
    case "NISAR_RSLC_CONCAT_PASS_MISMATCH":
    case "NISAR_RSLC_CONCAT_NON_CONTIGUOUS_FRAMES":
    case "NISAR_RSLC_CONCAT_MIXED_BAND_OR_LEVEL":
    case "NISAR_RSLC_CONCAT_UNSUPPORTED_LEVEL":
    case "NISAR_L2_MOSAIC_INCOMPATIBLE_SCHEMA":
    case "NISAR_MOSAIC_INCONSISTENT_RASTER_SCHEMA":
    case "NISAR_MOSAIC_MISSING_GUNW_QUALITY_LAYER":
    case "NISAR_MOSAIC_MIXED_BAND_OR_LEVEL":
    case "NISAR_MOSAIC_UNSUPPORTED_LEVEL":
    case "NISAR_MOSAIC_UNSUPPORTED_DTYPE":
      return t("downloads.detail.stitchFallbackCodeOrbitMismatch");
    case "NISAR_RSLC_CONCAT_IO":
    case "NISAR_RSLC_CONCAT_VERIFY_FAILED":
    case "NISAR_RSLC_CONCAT_UNSAFE_PATH":
    case "NISAR_RSLC_CONCAT_FINALIZE_FAILED":
    case "NISAR_RSLC_CONCAT_MANIFEST_WRITE_FAILED":
    case "NISAR_L2_MOSAIC_IO":
    case "NISAR_L2_MOSAIC_VERIFY_FAILED":
    case "NISAR_MOSAIC_IO_FAILED":
    case "NISAR_MOSAIC_UNSAFE_PATH":
    case "NISAR_MULTIFRAME_MANIFEST_WRITE_FAILED":
      return t("downloads.detail.stitchFallbackCodeIo");
    case "NISAR_RSLC_CONCAT_INCOMPLETE_GROUP":
    case "NISAR_RSLC_CONCAT_INSUFFICIENT_INPUTS":
    case "NISAR_L2_MOSAIC_INCOMPLETE_GROUP":
    case "NISAR_MOSAIC_INSUFFICIENT_INPUTS":
      return t("downloads.detail.stitchFallbackCodeIncompleteGroup");
    case "NISAR_RSLC_CONCAT_STORE_UPDATE_FAILED":
    case "NISAR_L2_MOSAIC_STORE_UPDATE_FAILED":
      return t("downloads.detail.stitchFallbackCodeStoreUpdate");
    case "S1_BURST_SAFE_MISSING_PAIR":
      return t("downloads.detail.s1SafeFallbackMissingPair");
    case "S1_BURST_SAFE_GAP":
      return t("downloads.detail.s1SafeFallbackGap");
    case "S1_BURST_SAFE_OUTPUT_EXISTS":
      return t("downloads.detail.s1SafeFallbackOutputExists");
    case "S1_BURST_SAFE_ESD_SINGLE_BURST":
      return t("downloads.detail.s1SafeFallbackEsdSingleBurst");
    case "S1_BURST_SAFE_XML_INVALID":
    case "S1_BURST_SAFE_TIFF_INVALID":
    case "S1_BURST_SAFE_VERIFY_FAILED":
    case "S1_BURST_SAFE_IO":
    case "S1_BURST_SAFE_ASSEMBLY_FAILED":
      return t("downloads.detail.s1SafeFallbackAssemblyFailed");
    default:
      return t("downloads.detail.stitchFallbackReasonGeneric");
  }
}

interface GroupOutcomeEntry {
  status: "fallback_separate" | "completed";
  mode: TaskStitchMode;
  code: string | null;
  frameSpan: string | null;
  frames: string[];
}

const DEFAULT_MULTIFRAME_GROUP_KEY = "__default__";

function readModeFromRecord(record: Record<string, unknown> | null | undefined): TaskStitchMode | null {
  if (!record || typeof record !== "object") return null;
  const rawMode =
    typeof record.mode === "string"
      ? record.mode
      : typeof record.multiframe_mode === "string"
        ? record.multiframe_mode
        : null;
  if (rawMode) {
    const lm = rawMode.trim().toLowerCase();
    if (lm === "s1_burst_safe" || lm.includes("s1_burst")) return "s1_burst_safe";
    if (lm.includes("rslc") || lm.includes("concat")) return "rslc_concat";
    if (lm.includes("mosaic") || lm.includes("l2")) return "l2_mosaic";
  }
  if (
    readBoolFlag(record, "concat_adjacent_rslc_frames") ||
    readBoolFlag(record, "nisar_rslc_concat_adjacent_frames")
  ) {
    return "rslc_concat";
  }
  if (readBoolFlag(record, "mosaic_adjacent_frames")) return "l2_mosaic";
  if (readBoolFlag(record, "s1_reconstruct_safe")) return "s1_burst_safe";
  return null;
}

function readGroupKey(record: Record<string, unknown> | null | undefined): string | null {
  if (!record || typeof record !== "object") return null;
  for (const key of ["group_id", "item_label"]) {
    const val = record[key];
    if (typeof val === "string" && val.trim()) {
      return val.trim();
    }
  }
  return null;
}

function absorbMultiframeRecordIntoMap(
  record: Record<string, unknown> | null | undefined,
  byGroup: Map<string, GroupOutcomeEntry>,
  defaultMode: TaskStitchMode | null,
): TaskStitchMode | null {
  if (!record || typeof record !== "object") return defaultMode;
  const recMode = readModeFromRecord(record) ?? defaultMode;
  const manifest = record.multiframe_manifest;
  if (manifest && typeof manifest === "object") {
    const mRec = manifest as Record<string, unknown>;
    const level = typeof mRec.product_level === "string" ? mRec.product_level.trim().toUpperCase() : "";
    const mMode: TaskStitchMode = recMode ?? (level === "RSLC" ? "rslc_concat" : "l2_mosaic");
    const groups = Array.isArray(mRec.groups) ? mRec.groups : [];
    groups.forEach((grp, idx) => {
      if (!grp || typeof grp !== "object") return;
      const gRec = grp as Record<string, unknown>;
      const gKey = readGroupKey(gRec) ?? `manifest_${idx}`;
      const frames: string[] = [];
      collectFrameTokensFromValue(gRec.frames, frames);
      const frameSpan =
        typeof gRec.frame_span_token === "string" && gRec.frame_span_token.trim()
          ? gRec.frame_span_token.trim()
          : null;
      if (isFallbackStatusValue(gRec.status)) {
        byGroup.set(gKey, {
          status: "fallback_separate",
          mode: mMode,
          code: extractAllowlistedMultiframeCode(gRec.diagnostic),
          frameSpan,
          frames,
        });
      } else if (isCompletedMultiframeStatusValue(gRec.status)) {
        byGroup.set(gKey, {
          status: "completed",
          mode: mMode,
          code: null,
          frameSpan,
          frames,
        });
      }
    });
  }

  const isFallback =
    record.fallback_separate === true ||
    isFallbackStatusValue(record.multiframe_status) ||
    isFallbackStatusValue(record.stitch_status) ||
    isFallbackStatusValue(record.status);
  const isCompleted =
    !isFallback &&
    (record.ok === true ||
      isCompletedMultiframeStatusValue(record.multiframe_status) ||
      isCompletedMultiframeStatusValue(record.stitch_status) ||
      isCompletedMultiframeStatusValue(record.status) ||
      isExplicitCompletedMultiframeCodeValue(record.code));
  if (!isFallback && !isCompleted) {
    return recMode;
  }
  const gKey = readGroupKey(record) ?? DEFAULT_MULTIFRAME_GROUP_KEY;
  const frames: string[] = [];
  collectFrameTokensFromValue(record.frames, frames);
  const frameSpan =
    typeof record.frame_span_token === "string" && record.frame_span_token.trim()
      ? record.frame_span_token.trim()
      : typeof record.frame_span === "string" && record.frame_span.trim()
        ? record.frame_span.trim()
        : null;
  if (isFallback) {
    const code =
      extractAllowlistedMultiframeCode(record.code) ??
      extractAllowlistedMultiframeCode(record.multiframe_fallback_code) ??
      extractAllowlistedMultiframeCode(record.multiframe_fallback_reason) ??
      extractAllowlistedMultiframeCode(record.fallback_reason) ??
      extractAllowlistedMultiframeCode(record.multiframe_diagnostic) ??
      extractAllowlistedMultiframeCode(record.diagnostic) ??
      extractAllowlistedMultiframeCode(record.error);
    byGroup.set(gKey, {
      status: "fallback_separate",
      mode: recMode ?? "rslc_concat",
      code,
      frameSpan,
      frames,
    });
  } else {
    const codeStr =
      typeof record.code === "string" ? record.code.trim().toLowerCase() : "";
    const inferredCompletedMode: TaskStitchMode =
      codeStr === "s1_burst_safe_completed"
        ? "s1_burst_safe"
        : codeStr === "l2_mosaic_completed"
          ? "l2_mosaic"
          : codeStr === "rslc_concat_completed"
            ? "rslc_concat"
            : (recMode ?? "rslc_concat");
    byGroup.set(gKey, {
      status: "completed",
      mode: inferredCompletedMode,
      code: null,
      frameSpan,
      frames,
    });
  }
  return recMode;
}

function synthesisSummaryFromCardSummary(
  so: TaskCardSummaryStitchOutcome | null | undefined,
): TaskMultiframeSynthesisSummary {
  if (!so) {
    return {
      hasAnyFallback: false,
      hasAnyCompleted: false,
      isMixed: false,
      fallbackGroupCount: 0,
      completedGroupCount: 0,
      fallbackMeta: null,
      completedMode: null,
    };
  }
  const hasAnyFallback = so.status === "fallback_separate" || so.status === "mixed";
  const hasAnyCompleted = so.status === "stitched" || so.status === "mixed";
  const isMixed = so.status === "mixed";
  return {
    hasAnyFallback,
    hasAnyCompleted,
    isMixed,
    fallbackGroupCount: hasAnyFallback ? 1 : 0,
    completedGroupCount: hasAnyCompleted ? 1 : 0,
    fallbackMeta: hasAnyFallback
      ? {
          mode: so.mode,
          code: null,
          reason: resolveMultiframeFallbackReason(null),
          frameSpan: so.frame_span ?? null,
          constituentFrames: [...so.constituent_frames],
          fallbackGroupCount: 1,
          completedGroupCount: hasAnyCompleted ? 1 : 0,
          isMixed,
        }
      : null,
    completedMode: hasAnyCompleted ? so.mode : null,
  };
}

function stitchMetaFromCardSummary(
  so: TaskCardSummaryStitchOutcome | null | undefined,
): TaskStitchMeta | null {
  if (!so || so.status === "fallback_separate") {
    return null;
  }
  return {
    mode: so.mode,
    constituentFrames: [...so.constituent_frames],
    frameSpan: so.frame_span ?? null,
    frameCount: so.frame_count ?? null,
    sceneCount: so.scene_count ?? null,
  };
}

/**
 * Resolves latest multiframe synthesis outcome independently per `group_id`.
 * A newer successful event for group X supersedes an earlier `fallback_separate` for group X,
 * while mixed groups keep each group's latest outcome intact.
 */
export function taskMultiframeSynthesisSummary(
  task: NisarTaskClassificationInput | null | undefined,
  extraItems?: NisarHierarchyItemInput | readonly NisarHierarchyItemInput[] | null,
  events?: readonly TaskEventLike[] | null,
): TaskMultiframeSynthesisSummary {
  if (!task) {
    return synthesisSummaryFromCardSummary(null);
  }
  const hasExtraOrEvents =
    (Array.isArray(extraItems) ? extraItems.length > 0 : Boolean(extraItems)) ||
    (task.items?.length ?? 0) > 0 ||
    (task.scene_items?.length ?? 0) > 0 ||
    (events?.length ?? 0) > 0;
  if (task.card_summary && !hasExtraOrEvents) {
    return synthesisSummaryFromCardSummary(task.card_summary.stitch_outcome);
  }
  const normalizedExtra: readonly NisarHierarchyItemInput[] = !extraItems
    ? []
    : Array.isArray(extraItems)
      ? extraItems
      : [extraItems as NisarHierarchyItemInput];
  const allItems: readonly NisarHierarchyItemInput[] = [
    ...normalizedExtra,
    ...(task.items ?? []),
    ...(task.scene_items ?? []),
  ];

  const byGroup = new Map<string, GroupOutcomeEntry>();
  let inferredMode: TaskStitchMode | null = null;
  inferredMode = absorbMultiframeRecordIntoMap(
    task.frozen_search_params as Record<string, unknown> | null | undefined,
    byGroup,
    inferredMode,
  );
  for (const item of allItems) {
    const meta = item.metadata && typeof item.metadata === "object"
      ? (item.metadata as Record<string, unknown>)
      : null;
    if (!meta) continue;
    inferredMode = absorbMultiframeRecordIntoMap(meta, byGroup, inferredMode);
    if (!inferredMode) {
      if (
        readEnvelopeBoolFlag(meta, "concat_adjacent_rslc_frames") ||
        readEnvelopeBoolFlag(meta, "nisar_rslc_concat_adjacent_frames")
      ) {
        inferredMode = "rslc_concat";
      } else if (readEnvelopeBoolFlag(meta, "mosaic_adjacent_frames")) {
        inferredMode = "l2_mosaic";
      }
    }
    const envelope = meta.nisar_subset_prepared_intent_v2_envelope;
    if (envelope && typeof envelope === "object") {
      inferredMode = absorbMultiframeRecordIntoMap(
        envelope as Record<string, unknown>,
        byGroup,
        inferredMode,
      );
    }
  }

  // Order events oldest-to-newest so latest event per group_id wins deterministically.
  // Persisted Store pages arrive DESC with numeric `sequence`; live events carry high sequences
  // or preserve arrival order after sequenced entries.
  const orderedEvents = (events ?? [])
    .map((ev, index) => ({ ev, index }))
    .filter((entry): entry is { ev: TaskEventLike; index: number } => Boolean(entry.ev && typeof entry.ev === "object"))
    .sort((a, b) => {
      const seqA = typeof a.ev.sequence === "number" && Number.isFinite(a.ev.sequence) ? a.ev.sequence : null;
      const seqB = typeof b.ev.sequence === "number" && Number.isFinite(b.ev.sequence) ? b.ev.sequence : null;
      if (seqA !== null && seqB !== null && seqA !== seqB) {
        return seqA - seqB;
      }
      if (seqA !== null && seqB === null) return -1;
      if (seqA === null && seqB !== null) return 1;
      return a.index - b.index;
    });

  for (const { ev } of orderedEvents) {
    if (ev.warning_kind === "manifest_write_failed") continue;
    const evRec = ev as Record<string, unknown>;
    const payloadRec = ev.payload && typeof ev.payload === "object" ? ev.payload : null;
    const dataRec = ev.data && typeof ev.data === "object" ? ev.data : null;
    const gKey =
      readGroupKey(evRec) ??
      readGroupKey(payloadRec) ??
      readGroupKey(dataRec) ??
      DEFAULT_MULTIFRAME_GROUP_KEY;
    const codeText = typeof ev.code === "string" ? ev.code.trim() : "";
    const msgText = typeof ev.message_zh === "string" ? ev.message_zh.trim() : "";
    const evType = typeof ev.event_type === "string" ? ev.event_type.trim() : "";

    const prevMode = inferredMode;
    if (payloadRec) {
      inferredMode = absorbMultiframeRecordIntoMap(
        { group_id: gKey, ...payloadRec, ...(ev.code ? { code: ev.code } : {}) },
        byGroup,
        inferredMode,
      );
    }
    if (dataRec) {
      inferredMode = absorbMultiframeRecordIntoMap(
        { group_id: gKey, ...dataRec, ...(ev.code ? { code: ev.code } : {}) },
        byGroup,
        inferredMode,
      );
    }
    inferredMode = absorbMultiframeRecordIntoMap(
      { group_id: gKey, ...evRec },
      byGroup,
      inferredMode,
    );

    const isFallbackMsg =
      evType === "nisar_multiframe_fallback" ||
      evType === "s1_burst_safe_fallback" ||
      /fallback_separate/i.test(codeText) ||
      /fallback_separate/i.test(msgText);
    const isCompletedMsg =
      !isFallbackMsg &&
      (evType === "nisar_multiframe_completed" ||
        evType === "s1_burst_safe_completed" ||
        isExplicitCompletedMultiframeCodeValue(codeText) ||
        msgText.includes("跨帧合成已完成") ||
        msgText.includes(".SAFE 重构已完成"));

    const isS1BurstSafeHint =
      /s1_burst_safe/i.test(codeText) ||
      /s1_burst_safe/i.test(msgText) ||
      msgText.includes(".SAFE") ||
      task.card_summary?.stitch_outcome?.mode === "s1_burst_safe";

    if (isFallbackMsg) {
      const m: TaskStitchMode =
        (evType === "s1_burst_safe_fallback" || isS1BurstSafeHint
          ? "s1_burst_safe"
          : /mosaic|l2/i.test(codeText) || /mosaic|l2/i.test(msgText)
            ? "l2_mosaic"
            : null) ??
        readModeFromRecord(payloadRec) ??
        readModeFromRecord(dataRec) ??
        prevMode ??
        inferredMode ??
        "rslc_concat";
      inferredMode = m;
      const code =
        extractAllowlistedMultiframeCode(codeText) ??
        extractAllowlistedMultiframeCode(msgText) ??
        extractAllowlistedMultiframeCode(payloadRec?.code) ??
        extractAllowlistedMultiframeCode(dataRec?.code);
      byGroup.set(gKey, {
        status: "fallback_separate",
        mode: m,
        code,
        frameSpan: byGroup.get(gKey)?.frameSpan ?? null,
        frames: byGroup.get(gKey)?.frames ?? [],
      });
    } else if (isCompletedMsg) {
      const m: TaskStitchMode =
        (evType === "s1_burst_safe_completed" || isS1BurstSafeHint
          ? "s1_burst_safe"
          : /mosaic|l2/i.test(codeText) || /mosaic|l2/i.test(msgText)
            ? "l2_mosaic"
            : /rslc|concat/i.test(codeText) || /rslc|concat/i.test(msgText)
              ? "rslc_concat"
              : null) ??
        readModeFromRecord(payloadRec) ??
        readModeFromRecord(dataRec) ??
        prevMode ??
        inferredMode ??
        "rslc_concat";
      inferredMode = m;
      byGroup.set(gKey, {
        status: "completed",
        mode: m,
        code: null,
        frameSpan: byGroup.get(gKey)?.frameSpan ?? null,
        frames: byGroup.get(gKey)?.frames ?? [],
      });
    }
  }

  if (byGroup.size === 0 && task.card_summary?.stitch_outcome) {
    return synthesisSummaryFromCardSummary(task.card_summary.stitch_outcome);
  }
  const fallbackGroups: GroupOutcomeEntry[] = [];
  const completedGroups: GroupOutcomeEntry[] = [];
  for (const entry of byGroup.values()) {
    if (entry.status === "fallback_separate") fallbackGroups.push(entry);
    else completedGroups.push(entry);
  }
  const hasAnyFallback = fallbackGroups.length > 0;
  const hasAnyCompleted = completedGroups.length > 0;
  const isMixed = hasAnyFallback && hasAnyCompleted;

  let fallbackMeta: TaskMultiframeFallbackMeta | null = null;
  if (hasAnyFallback) {
    const primary = fallbackGroups.find((g) => g.code !== null) ?? fallbackGroups[0];
    const frames = [...new Set(fallbackGroups.flatMap((g) => g.frames))];
    const frameSpan = fallbackGroups.find((g) => g.frameSpan !== null)?.frameSpan ?? null;
    fallbackMeta = {
      mode: primary.mode,
      code: primary.code,
      reason: resolveMultiframeFallbackReason(primary.code),
      frameSpan,
      constituentFrames: frames,
      fallbackGroupCount: fallbackGroups.length,
      completedGroupCount: completedGroups.length,
      isMixed,
    };
  }

  return {
    hasAnyFallback,
    hasAnyCompleted,
    isMixed,
    fallbackGroupCount: fallbackGroups.length,
    completedGroupCount: completedGroups.length,
    fallbackMeta,
    completedMode: completedGroups[0]?.mode ?? null,
  };
}

/**
 * Detects when a task requested cross-frame concatenation/mosaic (`l2_mosaic` or `rslc_concat`)
 * and its latest outcome per group still has at least one `fallback_separate` group.
 * Uses a strict static-code allowlist — NEVER echoes raw diagnostic text, paths, URLs, or tokens.
 */
export function taskMultiframeFallbackMeta(
  task: NisarTaskClassificationInput | null | undefined,
  extraItems?: NisarHierarchyItemInput | readonly NisarHierarchyItemInput[] | null,
  events?: readonly TaskEventLike[] | null,
): TaskMultiframeFallbackMeta | null {
  return taskMultiframeSynthesisSummary(task, extraItems, events).fallbackMeta;
}

function collectFrameTokensFromValue(val: unknown, out: string[]): void {
  if (!val) return;
  if (Array.isArray(val)) {
    for (const entry of val) {
      if (typeof entry === "string" || typeof entry === "number") {
        const clean = String(entry).trim();
        if (clean) out.push(clean);
      }
    }
    return;
  }
  if (typeof val === "string") {
    for (const part of val.split(/[,;\s]+/)) {
      const clean = part.trim();
      if (clean) out.push(clean);
    }
  }
}

/**
 * Detects cross-frame stitched/mosaicked tasks (`l2_mosaic` or `rslc_concat`)
 * ONLY from explicit backend stitching flags (`mosaic_adjacent_frames`,
 * `concat_adjacent_rslc_frames`) or canonical NISAR stitched HDF5 outputs
 * (`^NISAR_.*_(MOSAIC|CONCAT)(_SUBSET)?(-[0-9a-f]{8})?\.h5$`).
 * Never infers stitching from arbitrary non-NISAR filenames or free-form task titles.
 */
export function taskStitchMeta(
  task: NisarTaskClassificationInput | null | undefined,
  extraItems?: NisarHierarchyItemInput | readonly NisarHierarchyItemInput[] | null,
  events?: readonly TaskEventLike[] | null,
): TaskStitchMeta | null {
  if (!task) return null;
  const hasExtraOrEvents =
    (Array.isArray(extraItems) ? extraItems.length > 0 : Boolean(extraItems)) ||
    (task.items?.length ?? 0) > 0 ||
    (task.scene_items?.length ?? 0) > 0 ||
    (events?.length ?? 0) > 0;
  if (task.card_summary && !hasExtraOrEvents) {
    return stitchMetaFromCardSummary(task.card_summary.stitch_outcome);
  }
  const synthesis = taskMultiframeSynthesisSummary(task, extraItems, events);
  if (synthesis.hasAnyFallback && !synthesis.hasAnyCompleted) {
    return null;
  }
  const normalizedExtra: readonly NisarHierarchyItemInput[] = !extraItems
    ? []
    : Array.isArray(extraItems)
      ? extraItems
      : [extraItems as NisarHierarchyItemInput];
  const allItems: readonly NisarHierarchyItemInput[] = [
    ...normalizedExtra,
    ...(task.items ?? []),
    ...(task.scene_items ?? []),
  ];

  let mode: TaskStitchMode | null = null;
  const frozen = task.frozen_search_params as Record<string, unknown> | null | undefined;
  if (
    readBoolFlag(frozen, "concat_adjacent_rslc_frames") ||
    readBoolFlag(frozen, "nisar_rslc_concat_adjacent_frames")
  ) {
    mode = "rslc_concat";
  } else if (readBoolFlag(frozen, "mosaic_adjacent_frames")) {
    mode = "l2_mosaic";
  } else if (readBoolFlag(frozen, "s1_reconstruct_safe")) {
    mode = "s1_burst_safe";
  }

  const candidateTexts: string[] = [];
  for (const sceneId of task.scene_ids ?? []) {
    if (typeof sceneId === "string" && sceneId.trim()) candidateTexts.push(sceneId.trim());
  }

  const explicitFrames: string[] = [];
  const parsedGranuleFrames: string[] = [];
  let explicitFrameSpan: string | null = null;
  let spanFrameCount: number | null = null;

  for (const item of allItems) {
    const meta = item.metadata && typeof item.metadata === "object"
      ? (item.metadata as Record<string, unknown>)
      : null;
    if (meta) {
      if (
        !mode &&
        (readBoolFlag(meta, "concat_adjacent_rslc_frames") ||
          readBoolFlag(meta, "nisar_rslc_concat_adjacent_frames") ||
          readEnvelopeBoolFlag(meta, "concat_adjacent_rslc_frames") ||
          readEnvelopeBoolFlag(meta, "nisar_rslc_concat_adjacent_frames"))
      ) {
        mode = "rslc_concat";
      }
      if (
        !mode &&
        (readBoolFlag(meta, "mosaic_adjacent_frames") ||
          readEnvelopeBoolFlag(meta, "mosaic_adjacent_frames"))
      ) {
        mode = "l2_mosaic";
      }
      if (
        !mode &&
        (readBoolFlag(meta, "s1_reconstruct_safe") ||
          readEnvelopeBoolFlag(meta, "s1_reconstruct_safe"))
      ) {
        mode = "s1_burst_safe";
      }
      if (typeof meta.eostage_mosaic_frame_span === "string" && meta.eostage_mosaic_frame_span.trim()) {
        explicitFrameSpan = explicitFrameSpan ?? meta.eostage_mosaic_frame_span.trim();
      }
      if (typeof meta.mosaic_frame_span === "string" && meta.mosaic_frame_span.trim()) {
        explicitFrameSpan = explicitFrameSpan ?? meta.mosaic_frame_span.trim();
      }
      if (typeof meta.concat_frame_span === "string" && meta.concat_frame_span.trim()) {
        explicitFrameSpan = explicitFrameSpan ?? meta.concat_frame_span.trim();
      }
      collectFrameTokensFromValue(meta.eostage_mosaic_frames, explicitFrames);
      collectFrameTokensFromValue(meta.mosaic_frames, explicitFrames);
      collectFrameTokensFromValue(meta.concat_frames, explicitFrames);
      collectFrameTokensFromValue(meta.constituent_frames, explicitFrames);
      collectFrameTokensFromValue(meta.source_frames, explicitFrames);
      collectFrameTokensFromValue(meta.merged_frame_ids, explicitFrames);
      collectFrameTokensFromValue(meta.mosaic_group_frame_numbers, explicitFrames);
      for (const field of [
        meta.output_filename,
        meta.delivered_filename,
        meta.filename,
        meta.provider_product_id,
      ]) {
        if (typeof field === "string" && field.trim()) {
          candidateTexts.push(field.trim());
        }
      }
    }
    for (const field of [item.destination, item.display_name, item.scene_id, item.item_id]) {
      if (typeof field === "string" && field.trim()) {
        candidateTexts.push(field.trim());
      }
    }
  }

  for (const raw of candidateTexts) {
    const base = raw.split(/[\\/]/).pop() ?? raw;
    if (!mode) {
      if (CANONICAL_NISAR_CONCAT_FILE_RE.test(base)) {
        mode = "rslc_concat";
      } else if (CANONICAL_NISAR_MOSAIC_FILE_RE.test(base)) {
        mode = "l2_mosaic";
      }
    }
    if (/^NISAR_/i.test(base)) {
      const spanMatch = STITCH_FRAME_SPAN_RE.exec(base);
      if (spanMatch) {
        if (!explicitFrameSpan) {
          explicitFrameSpan = `F${spanMatch[1]}-${spanMatch[2]}`;
        }
        const startNum = Number.parseInt(spanMatch[1], 10);
        const endNum = Number.parseInt(spanMatch[2], 10);
        if (Number.isFinite(startNum) && Number.isFinite(endNum) && endNum >= startNum) {
          spanFrameCount = spanFrameCount ?? endNum - startNum + 1;
        }
      } else {
        const frameMatch = CANONICAL_NISAR_FRAME_RE.exec(base);
        if (frameMatch) {
          parsedGranuleFrames.push(frameMatch[1]);
        }
      }
    }
  }

  if (!mode && synthesis.hasAnyCompleted && synthesis.completedMode) {
    mode = synthesis.completedMode;
  }
  if (!mode) {
    return stitchMetaFromCardSummary(task.card_summary?.stitch_outcome);
  }

  const csStitchFallback = stitchMetaFromCardSummary(task.card_summary?.stitch_outcome);
  const itemUniqueFrames = [
    ...new Set(explicitFrames.length > 0 ? explicitFrames : parsedGranuleFrames),
  ];
  const uniqueFrames =
    itemUniqueFrames.length > 0
      ? itemUniqueFrames
      : [...(csStitchFallback?.constituentFrames ?? [])];
  const distinctSceneIds = [
    ...new Set(
      (task.scene_ids ?? [])
        .map((id) => (id || "").trim())
        .filter(Boolean),
    ),
  ];
  const frameSpan = explicitFrameSpan ?? csStitchFallback?.frameSpan ?? null;
  const frameCount =
    itemUniqueFrames.length > 0
      ? itemUniqueFrames.length
      : (spanFrameCount ?? csStitchFallback?.frameCount ?? null);
  const sceneCount =
    distinctSceneIds.length > 1
      ? distinctSceneIds.length
      : (csStitchFallback?.sceneCount ?? null);

  return {
    mode,
    constituentFrames: uniqueFrames,
    frameSpan,
    frameCount,
    sceneCount,
  };
}
