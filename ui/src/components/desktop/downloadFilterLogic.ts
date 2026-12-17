import { t } from "../../i18n/index.ts";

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
  items_count?: number | null;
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
  /(?:^|[^a-z0-9])(sentinel[-_\s]?[1235]p?|s1[abc]|alos[-_\s]?[12]?|palsar|landsat|hls|modis|viirs|copernicus[-_\s]?dem|cop[-_\s]?dem|cop30|srtm|nasadem|ecostress|emit|enmap|opera|eos[-_\s]?04|resourcesat|irs[-_\s]?1a|black[-_\s]?marble|worldcover|jrc[-_\s]?gsw|whu[-_\s]?clcd|tum[-_\s]?eot20|era5|gacos|noaa)(?:[^a-z0-9]|$)/i;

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
  const rawDataset = (task.dataset || "").trim();
  const dataset = rawDataset === "—" || rawDataset === "-" || rawDataset === "--" ? "" : rawDataset;
  const name = (task.name || "").trim();
  const taskType = (task.task_type || "").trim().toLowerCase();
  const providerLower = (task.provider || "").trim().toLowerCase();
  const sourceProviderLower = (task.source_provider_id || "").trim().toLowerCase();
  const auxKindLower = (task.auxiliary_kind || "").trim().toLowerCase();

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
    auxKindLower === "aux_poeorb" ||
    auxKindLower === "aux_resorb" ||
    taskType === "orbit" ||
    dataset.toLowerCase().includes("orbit") ||
    name.includes("精密轨道")
  ) {
    return "精密轨道 POEORB";
  }

  if (isNisarRadarTask(task)) {
    return "NISAR";
  }

  const dsLower = dataset.toLowerCase();
  const dsUpper = dataset.toUpperCase();
  const nameUpper = name.toUpperCase();

  if (
    taskType.startsWith("sentinel1") ||
    sourceProviderLower === "asf.catalog" ||
    sourceProviderLower === "asf.sentinel1"
  ) {
    if (taskType === "sentinel1_grd" || dsUpper.includes("GRD") || nameUpper.includes("GRD")) {
      return "Sentinel-1 GRD";
    }
    if (taskType === "sentinel1_slc" || dsUpper.includes("SLC") || nameUpper.includes("SLC")) {
      return "Sentinel-1 SLC";
    }
    if (taskType === "sentinel1_raw" || dsUpper.includes("RAW") || nameUpper.includes("RAW")) {
      return "Sentinel-1 RAW";
    }
    if (taskType === "sentinel1_ocn" || dsUpper.includes("OCN") || nameUpper.includes("OCN")) {
      return "Sentinel-1 OCN";
    }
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
    if (dsLower.includes("sentinel-1") || dsLower.includes("sentinel1") || dsLower.includes("s1")) {
      if (taskType === "sentinel1_grd" || dsUpper.includes("GRD") || nameUpper.includes("GRD")) {
        return "Sentinel-1 GRD";
      }
      if (taskType === "sentinel1_slc" || dsUpper.includes("SLC") || nameUpper.includes("SLC")) {
        return "Sentinel-1 SLC";
      }
      if (taskType === "sentinel1_raw" || dsUpper.includes("RAW") || nameUpper.includes("RAW")) {
        return "Sentinel-1 RAW";
      }
      if (taskType === "sentinel1_ocn" || dsUpper.includes("OCN") || nameUpper.includes("OCN")) {
        return "Sentinel-1 OCN";
      }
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
  if (typeKey === "builtin:gem_active_faults") return t("downloads.filter.gemActiveFaults");
  if (typeKey === "builtin:other") return t("downloads.filter.other");
  return typeKey;
}

export function taskProductBadgeMeta(
  task: NisarTaskClassificationInput | null | undefined,
  extraItems?: NisarHierarchyItemInput | readonly NisarHierarchyItemInput[] | null,
): { label: string; isSubset: boolean; modeLabel: string | null } {
  const nisarMeta = nisarTaskHierarchyMeta(task, extraItems);
  if (nisarMeta) {
    return {
      label: nisarMeta.attributeLabel ?? "",
      isSubset: nisarMeta.isSubset,
      modeLabel: null,
    };
  }
  const baseLabel = taskDataTypeLabel(taskDataTypeKey(task));
  return {
    label: baseLabel,
    isSubset: false,
    modeLabel: null,
  };
}

const CANONICAL_TASK_DISPLAY_NAME_MAP: Record<string, string> = {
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
  GEBCO_2026: "GEBCO 2026 全球海洋水深地形",
  NOAA_ETOPO_2022: "NOAA ETOPO 2022 全球高程",
  ALOS_PALSAR_MOSAIC: "ALOS PALSAR 25m 镶嵌数据集",
  ESA_WORLDCOVER: "ESA WorldCover 土地覆盖",
  JRC_GSW: "JRC 全球地表水",
  MODIS_NDVI: "MODIS NDVI 植被指数",
  SENTINEL_5P: "Sentinel-5P 大气遥感",
  NASA_ECOSTRESS: "NASA ECOSTRESS 地表温度",
  NASA_EMIT: "NASA EMIT 高光谱",
  NASA_BLACK_MARBLE: "NASA 黑夜灯光 (Black Marble)",
  DLR_ENMAP: "DLR EnMAP 高光谱",
  WHU_CLCD: "WHU CLCD 中国年度土地覆盖",
  TUM_EOT20: "TUM EOT20 潮汐模型",
  OPEN_METEO_ERA5: "ERA5 再分析气象网格",
  NOAA_AWS_WEATHER: "NOAA 实时气象观测",
  BHOONIDHI_SBAND_PRODUCTS: "NISAR",
  BHOONIDHI_EOS04_MRS_L2B: "EOS-04 MRS L2B (ARD)",
  BHOONIDHI_RESOURCESAT_LISS4: "ResourceSat-2/2A LISS-4",
  BHOONIDHI_IRS1A_LISS: "IRS-1A 历史光学 (LISS-1/2)",
  BHOONIDHI_EOS04_SM: "EOS-04 500 m 土壤湿度",
  OPERA_RTC_S1: "NASA OPERA RTC-S1 (30 m COG)",
  MPC_S1_RTC: "Sentinel-1 RTC (MPC 10m COG)",
  GEM_ACTIVE_FAULTS: "GEM 全球活动断层参考层 (GeoJSON)",
  "GEODESY.GEM.ACTIVE-FAULTS.V1": "GEM 全球活动断层参考层 (GeoJSON)",
  NISAR_HDF5_SUBSET: "NISAR",
  NISAR_PRODUCTS: "NISAR",
  NISAR_ASF_CMR: "NISAR",
  GEE_CATALOG: "Google Earth Engine 云端数据",
  XYZ_SATELLITE_TILES: "全球高精度瓦片拼接",
  "OPTICAL.LANDSAT.C2.L2": "Landsat C2 L2 光学影像",
  "OPTICAL.SENTINEL-2.L2A": "Sentinel-2 L2A 光学影像",
  "OPTICAL.SENTINEL-2.L1C": "Sentinel-2 L1C 光学影像",
  "OPTICAL.SENTINEL-3.STANDARD": "Sentinel-3 标准光学产品",
  "SAR.SENTINEL-1.SLC": "Sentinel-1 SLC",
  "SAR.SENTINEL-1.GRD": "Sentinel-1 GRD",
  "SAR.NISAR.L.RSLC.PROVISIONAL.V1": "NISAR",
  "SAR.NISAR.L.RSLC.VALIDATED.V1": "NISAR",
  "SAR.NISAR.S.SSAR.RSLC.V1": "NISAR",
  "DEM.COP30.V1": "Copernicus DEM 30m (GLO-30)",
  "DEM.COP90.V1": "Copernicus DEM 90m (GLO-90)",
  "DEM.AW3D30-ELLIPSOIDAL.V1": "ALOS World 3D 椭球高 (AW3D30)",
  "DEM.SRTM-GL1-ELLIPSOIDAL.V1": "SRTM GL1 椭球高 (30m)",
  "DEM.ASTER-GDEM.V3": "ASTER GDEM v3 30m",
};

const CANONICAL_PROVIDER_LABEL_MAP: Record<string, string> = {
  get "compat.dem"() { return t("downloads.row.unknownChannel"); },
  "compat.sar": "NASA ASF DAAC",
  "compat.optical": "光学卫星归档中心",
  "compat.gacos": "GACOS 官方申请",
  "gacos.webform": "GACOS 官方申请",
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
  nisar_subset: "NISAR 在线裁剪",
  gee_cloud: "Google Earth Engine",
  gee: "Google Earth Engine",
  xyz_tiles: "全球瓦片图源",
  COPERNICUS_AWS: "Copernicus AWS 公开 COG",
  OPENTOPOGRAPHY: "OpenTopography API",
  FABDEM_PUBLIC: "FABDEM 公开数据",
  GEM15_PUBLIC: "GEM-15 公开数据",
  NISAR_DEM_ASF: "NASA ASF NISAR DEM",
  ASF_CMR: "NASA ASF DAAC",
  CDSE: "Copernicus Data Space",
  USGS_M2M: "USGS M2M",
  MPC: "Microsoft Planetary Computer",
  EARTH_SEARCH: "Earth Search",
  BHOONIDHI: "ISRO Bhoonidhi",
  NISAR_SUBSET: "NASA ASF NISAR 在线裁剪",
  GACOS: "GACOS 官方申请",
  "asf.nasa.earthdata": "NASA ASF DAAC / Earthdata",
  "microsoft.planetary-computer": "Microsoft Planetary Computer",
  "element84.earth-search": "Earth Search",
  "usgs.eros.m2m": "USGS M2M",
  "copernicus.dataspace.odata": "Copernicus Data Space",
  "isro.nrsc.bhoonidhi": "ISRO Bhoonidhi",
  "comet.licsar.portal": "COMET-LiCSAR",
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

/**
 * 将底层原始数据集代号（如 COP30、bhoonidhi_sband_products、内部点号 ID）规范化为人类可读名称。
 */
export function normalizeTaskDisplayName(
  task:
    | {
        name?: string | null;
        dataset?: string | null;
        category?: string | null;
        provider?: string | null;
        source_provider_id?: string | null;
        task_type?: string | null;
      }
    | null
    | undefined
): string {
  if (isNisarRadarTask(task)) {
    return "NISAR";
  }
  const rawName = (task?.name || "").trim();
  const fallbackDs = (task?.dataset || "").trim();
  const mappedFallback = CANONICAL_TASK_DISPLAY_NAME_MAP[fallbackDs.toUpperCase()];
  if (!rawName || (task?.category === "dem_convert" && rawName === "SAR 影像")) {
    return mappedFallback || fallbackDs || (task?.category === "dem_convert" ? "DEM 高程" : "未命名任务");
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
export function normalizeTaskProviderLabel(provider: string | null | undefined): string {
  const raw = (provider || "").trim();
  if (!raw) return "";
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
  const firstItemMeta =
    task?.items?.[0]?.metadata ?? task?.scene_items?.[0]?.metadata ?? null;
  let loadedEnvelope: unknown = null;
  let loadedMeta: Record<string, unknown> | null = null;
  if (loadedEnvelopeOrMeta && typeof loadedEnvelopeOrMeta === "object" && !Array.isArray(loadedEnvelopeOrMeta)) {
    const rec = loadedEnvelopeOrMeta as Record<string, unknown>;
    if ("metadata" in rec || "envelope" in rec) {
      loadedMeta =
        rec.metadata && typeof rec.metadata === "object" && !Array.isArray(rec.metadata)
          ? (rec.metadata as Record<string, unknown>)
          : null;
      loadedEnvelope =
        rec.envelope && typeof rec.envelope === "object"
          ? rec.envelope
          : loadedMeta?.nisar_subset_prepared_intent_v2_envelope;
    } else {
      loadedEnvelope = loadedEnvelopeOrMeta;
    }
  }

  const itemSources: NisarHierarchyItemInput[] = [
    ...(task?.items ?? []),
    ...(task?.scene_items ?? []),
    ...(loadedMeta ? [{ metadata: loadedMeta }] : []),
    ...(loadedEnvelope
      ? [{ metadata: { nisar_subset_prepared_intent_v2_envelope: loadedEnvelope } }]
      : []),
  ];
  const isSubset = task ? isNisarSubsetTaskIndicators(task, itemSources) : false;
  if (!isSubset) return null;

  const effectiveMeta = loadedMeta ?? firstItemMeta;
  const rawEnvelope =
    loadedEnvelope && typeof loadedEnvelope === "object"
      ? loadedEnvelope
      : effectiveMeta?.nisar_subset_prepared_intent_v2_envelope;

  let frequencies: string[] = [];
  let polarizations: string[] = [];
  let layers: string[] = [];

  if (rawEnvelope && typeof rawEnvelope === "object") {
    const env = rawEnvelope as Record<string, unknown>;
    let intentRecord: Record<string, unknown> | null = null;
    if (typeof env.canonical_intent_json === "string" && env.canonical_intent_json.length <= 2_000_000) {
      try {
        const parsed = JSON.parse(env.canonical_intent_json);
        if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
          intentRecord = parsed as Record<string, unknown>;
        }
      } catch {
        intentRecord = null;
      }
    }
    const freqSource = intentRecord ?? env;
    frequencies = uniqueStrings(
      Array.isArray(freqSource.selected_frequencies)
        ? (freqSource.selected_frequencies as unknown[]).map(normalizeFrequencyToken)
        : freqSource.selected_frequency != null
          ? [normalizeFrequencyToken(freqSource.selected_frequency)]
          : [],
    );
    polarizations = uniqueStrings(
      Array.isArray(freqSource.selected_polarizations)
        ? (freqSource.selected_polarizations as unknown[]).map((v) => String(v ?? "").trim())
        : [],
    );
  }

  if (frequencies.length === 0 && Array.isArray(effectiveMeta?.subset_frequencies)) {
    frequencies = uniqueStrings(
      (effectiveMeta.subset_frequencies as unknown[]).map(normalizeFrequencyToken),
    );
  }
  if (polarizations.length === 0 && Array.isArray(effectiveMeta?.subset_polarizations)) {
    polarizations = uniqueStrings(
      (effectiveMeta.subset_polarizations as unknown[]).map((v) => String(v ?? "").trim()),
    );
  }
  if (polarizations.length === 0 && Array.isArray(effectiveMeta?.subset_datasets)) {
    layers = uniqueStrings(
      (effectiveMeta.subset_datasets as unknown[]).map(normalizeSubsetLayerToken),
    );
  }

  const parts: string[] = [];
  if (frequencies.length > 0) {
    parts.push(t("downloads.row.subsetParamBand", { value: frequencies.join("+") }));
  }
  if (polarizations.length > 0) {
    parts.push(t("downloads.row.subsetParamPolarization", { value: polarizations.join("+") }));
  } else if (layers.length > 0) {
    const allPols = layers.every((layer) => /^(HH|HV|VH|VV|RH|RV)$/i.test(layer));
    if (allPols) {
      parts.push(
        t("downloads.row.subsetParamPolarization", {
          value: layers.map((layer) => layer.toUpperCase()).join("+"),
        }),
      );
    } else {
      parts.push(t("downloads.row.subsetParamLayers", { value: layers.join(", ") }));
    }
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}
