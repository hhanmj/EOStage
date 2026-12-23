import type { BuildSearchRequestParams } from "./searchRequest";
import { t, type MessageKey } from "../../i18n/index.ts";
import type { SourceDescriptor } from "./types";
import type { Bbox } from "../../lib/bridge";
import { explainActionError, explainErrorCode, lookupErrorText } from "./errorExplanations.ts";
import { parseSarFilterNumberOrRange, sarFilterProfile } from "./sarFilterProfile.ts";
import { normalizePlatformSelection } from "../../lib/dataSourceFilterContract.ts";

export type ManualConditionsGroup = "source" | "aoi" | "time" | "orbit";

export interface ManualConditionsState {
  resourceId?: string;
  activeResourceId?: string;
  aoiGeometry?: Record<string, unknown> | null;
  aoiName?: string;
  startDate?: string | null;
  endDate?: string | null;
  platforms?: string[];
  productType?: string | null;
  polarizations?: string[];
  beamModes?: string[];
  lookDirection?: string | null;
  burstStrategy?: "all" | "primary" | null;
  orbitDirection?: string | null;
  relativeOrbit?: number | string | null;
  path?: number | string | null;
  frame?: number | string | null;
  relativeOrbitProfile?: { min?: number | null; max?: number | null; supportsRange?: boolean } | null;
  pathProfile?: { min?: number | null; max?: number | null; supportsRange?: boolean } | null;
  frameProfile?: {
    valueType: string;
    exactWidth?: number | null;
    min?: number | null;
    max?: number | null;
    supportsRange?: boolean;
  } | null;
}

export interface ConditionValidationError {
  field: string;
  message: string;
}

/**
 * 转换条件状态为 BuildSearchRequestParams，严格不产生超出契约的字段
 */
export function conditionsToSearchParams(state: ManualConditionsState): BuildSearchRequestParams {
  const resourceId = state.resourceId ?? state.activeResourceId ?? "";
  const aoiGeometry = state.aoiGeometry ?? null;
  const aoiName = state.aoiName ?? "";
  const startDate = state.startDate ?? null;
  const endDate = state.endDate ?? null;
  const productType = state.productType ?? null;
  const availablePlatforms = sarFilterProfile(resourceId)?.platforms ?? [];
  const platforms = normalizePlatformSelection(state.platforms, availablePlatforms);

  let orbitDirection: string | null = null;
  if (state.orbitDirection && state.orbitDirection !== "all") {
    orbitDirection = state.orbitDirection;
  }

  const parsedRelativeOrbit = parseSarFilterNumberOrRange(state.relativeOrbit, {
    allowRange: state.relativeOrbitProfile?.supportsRange !== false,
  });
  let relativeOrbit: number | string | null = null;
  if (parsedRelativeOrbit.kind === "single") {
    relativeOrbit = parsedRelativeOrbit.numeric;
  } else if (
    parsedRelativeOrbit.kind === "range" &&
    parsedRelativeOrbit.startNum <= parsedRelativeOrbit.endNum
  ) {
    relativeOrbit = `${parsedRelativeOrbit.startRaw}-${parsedRelativeOrbit.endRaw}`;
  }

  let pathValue: number | string | null | undefined = state.path;
  if (typeof state.path === "string") {
    const parsedPath = parseSarFilterNumberOrRange(state.path, {
      allowRange: state.pathProfile?.supportsRange !== false,
    });
    if (parsedPath.kind === "single") {
      pathValue = parsedPath.numeric;
    } else if (parsedPath.kind === "range" && parsedPath.startNum <= parsedPath.endNum) {
      pathValue = `${parsedPath.startRaw}-${parsedPath.endRaw}`;
    }
  }

  const parsedFrame = parseSarFilterNumberOrRange(state.frame, {
    allowRange: state.frameProfile?.supportsRange !== false,
  });
  let frame: number | string | null = null;
  if (parsedFrame.kind === "single") {
    frame = state.frameProfile?.exactWidth ? parsedFrame.raw : parsedFrame.numeric;
  } else if (parsedFrame.kind === "range" && parsedFrame.startNum <= parsedFrame.endNum) {
    frame = `${parsedFrame.startRaw}-${parsedFrame.endRaw}`;
  }

  return {
    resourceId,
    aoiGeometry,
    aoiName,
    startDate,
    endDate,
    platforms,
    productType,
    polarizations: state.polarizations,
    ...(state.beamModes !== undefined ? { beamModes: state.beamModes } : {}),
    ...(state.lookDirection !== undefined
      ? {
          lookDirection:
            state.lookDirection && state.lookDirection !== "all"
              ? state.lookDirection
              : null,
        }
      : {}),
    orbitDirection,
    relativeOrbit,
    path: pathValue,
    frame,
    ...(state.burstStrategy !== undefined ? { burstStrategy: state.burstStrategy } : {}),
  };
}

export interface RestoredBatchConditions {
  polarizations: string[];
  beamModes: string[];
  lookDirection: string | null;
  burstStrategy: "all" | "primary" | null;
}

function normalizeStringList(raw: unknown): string[] {
  if (Array.isArray(raw)) {
    return raw
      .filter((v): v is string => typeof v === "string")
      .map((v) => v.trim())
      .filter((v) => v.length > 0);
  }
  if (typeof raw === "string") {
    return raw
      .split(",")
      .map((v) => v.trim())
      .filter((v) => v.length > 0);
  }
  return [];
}

/**
 * Issue #8 尾项：从冷启动已保存批次查询（或其 filters 子结构）中提取
 * 极化（polarizations）、波束模式（beamModes）、视向（lookDirection）与 Burst 策略（burstStrategy）
 */
export function restoreConditionsFromBatchQuery(
  query: Record<string, unknown> | null | undefined
): RestoredBatchConditions {
  if (!query || typeof query !== "object") {
    return {
      polarizations: [],
      beamModes: [],
      lookDirection: null,
      burstStrategy: null,
    };
  }
  const filters =
    query.filters && typeof query.filters === "object"
      ? (query.filters as Record<string, unknown>)
      : null;

  const rawPolarizations =
    query.polarizations ??
    query.polarization ??
    query.selected_polarizations ??
    filters?.polarizations ??
    filters?.polarization ??
    filters?.selected_polarizations;
  const polarizations = normalizeStringList(rawPolarizations);

  const burstObj =
    (query.burst && typeof query.burst === "object"
      ? (query.burst as Record<string, unknown>)
      : null) ??
    (filters?.burst && typeof filters.burst === "object"
      ? (filters.burst as Record<string, unknown>)
      : null);

  const rawBeamModes =
    query.beam_modes ??
    query.beamModes ??
    query.beam_mode ??
    query.beamMode ??
    filters?.beam_modes ??
    filters?.beamModes ??
    filters?.beam_mode ??
    filters?.beamMode;
  // SLC Burst carries its swath under `burst.subswath` instead of `beam_modes`.
  const restoredBeamModes = normalizeStringList(rawBeamModes);
  const beamModes =
    restoredBeamModes.length > 0
      ? restoredBeamModes
      : normalizeStringList(burstObj?.subswath ?? burstObj?.subSwath ?? burstObj?.swath);

  const rawLookDirection =
    query.look_direction ??
    query.lookDirection ??
    filters?.look_direction ??
    filters?.lookDirection;
  const lookDirection =
    typeof rawLookDirection === "string" && rawLookDirection.trim().length > 0
      ? rawLookDirection.trim().toUpperCase()
      : null;

  const rawBurstStrategy =
    query.burst_asset_policy ??
    query.burstAssetPolicy ??
    query.burst_strategy ??
    query.burstStrategy ??
    query.asset_policy ??
    filters?.burst_asset_policy ??
    filters?.burstAssetPolicy ??
    filters?.burst_strategy ??
    filters?.burstStrategy ??
    filters?.asset_policy ??
    burstObj?.asset_policy ??
    burstObj?.burst_asset_policy;
  let burstStrategy: "all" | "primary" | null = null;
  if (typeof rawBurstStrategy === "string") {
    const normalized = rawBurstStrategy.trim().toLowerCase();
    if (normalized === "all" || normalized === "all_files" || normalized === "full") {
      burstStrategy = "all";
    } else if (
      normalized === "primary" ||
      normalized === "primary_only" ||
      normalized === "tiff_only" ||
      normalized === "data_only"
    ) {
      burstStrategy = "primary";
    }
  }

  return {
    polarizations,
    beamModes,
    lookDirection,
    burstStrategy,
  };
}

/**
 * 校验输入有效性，返回以字段为键的中文错误列表
 */
function validateNumericOrRangeField(
  errors: ConditionValidationError[],
  opts: {
    field: "relativeOrbit" | "path" | "frame";
    value: number | string | null | undefined;
    min: number | null;
    max: number | null;
    exactWidth?: number | null;
    supportsRange?: boolean;
    integerKey: MessageKey;
    outOfRangeKey: MessageKey;
    rangeOrderKey: MessageKey;
    digitsKey?: MessageKey;
  },
): void {
  if (opts.value === undefined || opts.value === null) return;
  const parsed = parseSarFilterNumberOrRange(opts.value, {
    allowRange: opts.supportsRange !== false,
  });
  if (parsed.kind === "empty") return;
  if (parsed.kind === "invalid") {
    if (opts.exactWidth && opts.digitsKey) {
      errors.push({ field: opts.field, message: t(opts.digitsKey, { width: opts.exactWidth }) });
    } else {
      errors.push({ field: opts.field, message: t(opts.integerKey) });
    }
    return;
  }

  if (parsed.kind === "single") {
    if (opts.exactWidth && opts.digitsKey) {
      if (!/^\d+$/.test(parsed.raw) || parsed.raw.length !== opts.exactWidth) {
        errors.push({ field: opts.field, message: t(opts.digitsKey, { width: opts.exactWidth }) });
        return;
      }
    }
    if ((opts.min !== null && parsed.numeric < opts.min) || (opts.max !== null && parsed.numeric > opts.max)) {
      if (opts.min !== null && opts.max !== null) {
        errors.push({
          field: opts.field,
          message: t(opts.outOfRangeKey, { min: opts.min, max: opts.max }),
        });
      }
    }
    return;
  }

  if (opts.exactWidth && opts.digitsKey) {
    if (parsed.startRaw.length !== opts.exactWidth || parsed.endRaw.length !== opts.exactWidth) {
      errors.push({ field: opts.field, message: t(opts.digitsKey, { width: opts.exactWidth }) });
      return;
    }
  }
  if (parsed.startNum > parsed.endNum) {
    errors.push({ field: opts.field, message: t(opts.rangeOrderKey) });
    return;
  }
  if (
    (opts.min !== null && (parsed.startNum < opts.min || parsed.endNum < opts.min)) ||
    (opts.max !== null && (parsed.startNum > opts.max || parsed.endNum > opts.max))
  ) {
    if (opts.min !== null && opts.max !== null) {
      errors.push({
        field: opts.field,
        message: t(opts.outOfRangeKey, { min: opts.min, max: opts.max }),
      });
    }
  }
}

export function validateConditions(state: ManualConditionsState): ConditionValidationError[] {
  const errors: ConditionValidationError[] = [];

  validateNumericOrRangeField(errors, {
    field: "relativeOrbit",
    value: state.relativeOrbit,
    min: state.relativeOrbitProfile?.min ?? null,
    max: state.relativeOrbitProfile?.max ?? null,
    supportsRange: state.relativeOrbitProfile?.supportsRange,
    integerKey: "mapWorkbench.helpers.relativeOrbitInteger",
    outOfRangeKey: "mapWorkbench.helpers.relativeOrbitOutOfRange",
    rangeOrderKey: "common.validation.pathRangeOrder",
  });

  validateNumericOrRangeField(errors, {
    field: "path",
    value: state.path,
    min: state.pathProfile?.min ?? null,
    max: state.pathProfile?.max ?? null,
    supportsRange: state.pathProfile?.supportsRange,
    integerKey: "mapWorkbench.helpers.pathInteger",
    outOfRangeKey: "mapWorkbench.helpers.pathOutOfRange",
    rangeOrderKey: "common.validation.pathRangeOrder",
  });

  validateNumericOrRangeField(errors, {
    field: "frame",
    value: state.frame,
    min: state.frameProfile?.min ?? null,
    max: state.frameProfile?.max ?? null,
    exactWidth: state.frameProfile?.exactWidth ?? null,
    supportsRange: state.frameProfile?.supportsRange,
    integerKey: "mapWorkbench.helpers.frameInteger",
    outOfRangeKey: "mapWorkbench.helpers.frameOutOfRange",
    rangeOrderKey: "common.validation.frameRangeOrder",
    digitsKey: "mapWorkbench.helpers.frameDigits",
  });

  return errors;
}

export type QuickRangeKind = "3m" | "6m" | "1y" | "3y" | "5y";

/**
 * 计算近3月/近半年/近1年/近3年/近5年的起止日期（本地日历，月末截断）
 */
export function quickRange(
  kind: QuickRangeKind,
  now: Date
): { startDate: string; endDate: string } {
  const endY = now.getFullYear();
  const endM = String(now.getMonth() + 1).padStart(2, "0");
  const endD = String(now.getDate()).padStart(2, "0");
  const endDate = `${endY}-${endM}-${endD}`;

  const monthsToSubtract =
    kind === "3m"
      ? 3
      : kind === "6m"
        ? 6
        : kind === "1y"
          ? 12
          : kind === "3y"
            ? 36
            : 60;
  const totalMonths = now.getFullYear() * 12 + now.getMonth() - monthsToSubtract;
  const startYear = Math.floor(totalMonths / 12);
  const startMonth = totalMonths % 12;

  const daysInMonth = new Date(startYear, startMonth + 1, 0).getDate();
  const startDay = Math.min(now.getDate(), daysInMonth);

  const startY = String(startYear);
  const startMStr = String(startMonth + 1).padStart(2, "0");
  const startDStr = String(startDay).padStart(2, "0");
  const startDate = `${startY}-${startMStr}-${startDStr}`;

  return { startDate, endDate };
}

/**
 * 分组默认全展开状态
 */
export function initialGroupState(): Record<ManualConditionsGroup, boolean> {
  return {
    source: true,
    aoi: true,
    time: true,
    orbit: true,
  };
}

/**
 * 切换指定分组折叠状态（仅影响该分组）
 */
export function toggleGroup(
  state: Record<ManualConditionsGroup, boolean>,
  id: ManualConditionsGroup
): Record<ManualConditionsGroup, boolean> {
  return {
    ...state,
    [id]: !state[id],
  };
}

/**
 * 来源短标签：去掉空格后的中文说明（「Sentinel-1 雷达卫星」→「Sentinel-1」）；
 * 紧贴在拉丁词后的汉字属于名称本身（「NISAR L波段 (ASF)」保持完整）；若为空则回退至全名
 */
export function shortSourceLabel(displayNameZh: string | null | undefined): string {
  if (!displayNameZh) return "";
  const match = displayNameZh.match(/\s[\p{Script=Han}]/u);
  if (!match || match.index === undefined) {
    return displayNameZh.trim();
  }
  const before = displayNameZh.slice(0, match.index).trim();
  return before || displayNameZh.trim();
}

/**
 * 来源摘要
 */
export function sourceSummary(descriptor: SourceDescriptor | null | undefined): string {
  if (!descriptor) return "";
  const raw = descriptor.display_name_zh || (descriptor as { display_name?: string }).display_name || "";
  return shortSourceLabel(raw);
}

function formatKm(km: number): string {
  const rounded = Math.round(km);
  if (rounded < 1) {
    return "<1";
  }
  return String(rounded);
}

/**
 * AOI 摘要：计算宽高（纬度 cos(lat) 换算），不包含猜测形状
 */
export function aoiSummary(
  bbox: Bbox | { west: number; south: number; east: number; north: number } | null | undefined,
  label?: string | null
): { name: string; sizeText: string } {
  if (!bbox) {
    return { name: t("mapWorkbench.helpers.notSet"), sizeText: "" };
  }

  const { west, south, east, north } = bbox;
  const midLat = (south + north) / 2;
  const midLatRad = (midLat * Math.PI) / 180;

  const deltaLat = Math.abs(north - south);
  const heightKm = deltaLat * 111.32;

  let deltaLng = Math.abs(east - west);
  if (deltaLng > 180) {
    deltaLng = 360 - deltaLng;
  }
  const widthKm = deltaLng * 111.32 * Math.cos(midLatRad);

  const sizeText = t("mapWorkbench.helpers.approximateSize", { width: formatKm(widthKm), height: formatKm(heightKm) });
  const name = (label && label.trim()) || t("mapWorkbench.helpers.notSet");

  return { name, sizeText };
}

/**
 * 时间跨度摘要：inclusive 天数
 */
export function timeSummary(start?: string | null, end?: string | null): string {
  if (!start || !end) return "";
  const startMatch = start.trim().match(/^(\d{4})-(\d{2})-(\d{2})$/);
  const endMatch = end.trim().match(/^(\d{4})-(\d{2})-(\d{2})$/);
  if (!startMatch || !endMatch) return "";

  const sY = Number(startMatch[1]);
  const sM = Number(startMatch[2]) - 1;
  const sD = Number(startMatch[3]);

  const eY = Number(endMatch[1]);
  const eM = Number(endMatch[2]) - 1;
  const eD = Number(endMatch[3]);

  const sUtc = Date.UTC(sY, sM, sD);
  const eUtc = Date.UTC(eY, eM, eD);

  if (eUtc < sUtc) return "";

  const diffDays = Math.round((eUtc - sUtc) / (24 * 60 * 60 * 1000)) + 1;
  return t("mapWorkbench.helpers.days", { days: diffDays });
}

/**
 * 仅筛选 family === 'sar' 的来源选项
 */
export function sarSourceOptions(
  descriptors: SourceDescriptor[]
): Array<{ value: string; label: string }> {
  if (!descriptors || !Array.isArray(descriptors)) return [];
  return descriptors
    .filter((d) => d.family === "sar")
    .map((d) => ({
      value: d.resource_id,
      label: d.display_name_zh,
    }));
}

function formatToolResultError(
  result: Record<string, unknown> | null | undefined,
  fallback: string,
): string {
  const errObj =
    result?.error && typeof result.error === "object"
      ? (result.error as Record<string, unknown>)
      : null;
  const rawCode =
    typeof errObj?.code === "string"
      ? errObj.code
      : typeof result?.code === "string"
        ? result.code
        : undefined;
  const rawContext = typeof result?.context === "string" ? result.context.trim() : "";
  if (rawCode === "V3_STORE_READINESS_UNSUPPORTED" && rawContext === "formal_dem_download") {
    return t("errors.bridgeText.demNativeGisUnavailable");
  }
  if (rawCode === "V3_STORE_READINESS_UNSUPPORTED" && rawContext === "formal_dem_credential") {
    return t("errors.bridgeText.demCredentialUnavailable");
  }
  if (rawCode) {
    const codeText = explainErrorCode(rawCode) || lookupErrorText("bridge", rawCode);
    if (codeText) return codeText;
  }
  const explained = explainActionError(result?.error ?? result, "");
  if (explained) return explained;
  const rawReason =
    typeof result?.error === "string"
      ? result.error.trim()
      : typeof errObj?.message === "string"
        ? errObj.message.trim()
        : "";
  if (rawReason && !rawReason.includes("\n")) {
    return rawReason.startsWith(fallback) ? rawReason : `${fallback}：${rawReason}`;
  }
  return fallback;
}

export type ToolResultKind = "dem" | "orbit" | "convert";

/**
 * 将工具执行结果格式化为单行文本（DEM、精密轨道、高程转换）
 */
export function toolResultLine(
  kind: ToolResultKind,
  result: Record<string, unknown> | null | undefined
): string {
  if (!result || result.ok === false) {
    const fallback =
      kind === "dem"
        ? t("mapWorkbench.helpers.demPlanningFailed")
        : kind === "orbit"
        ? t("mapWorkbench.helpers.orbitMatchFailed")
        : t("mapWorkbench.helpers.conversionFailed");
    return formatToolResultError(result, fallback);
  }

  if (kind === "dem") {
    const rawTile =
      result.tile_count ??
      (result.plan as Record<string, unknown> | undefined)?.tile_count;
    if (typeof rawTile === "number" && Number.isFinite(rawTile)) {
      return t("mapWorkbench.helpers.demTilesPlannedCount", { tiles: rawTile });
    }
    return t("mapWorkbench.helpers.demTilesPlanned");
  }

  if (kind === "orbit") {
    const count =
      result.matched_count ??
      result.orbit_files ??
      (result.report as Record<string, unknown> | undefined)?.matched_count;
    if (typeof count === "number" && Number.isFinite(count)) {
      return t("mapWorkbench.helpers.orbitFilesMatchedCount", { files: count });
    }
    return t("mapWorkbench.helpers.orbitMatchComplete");
  }

  if (kind === "convert") {
    const outputPath = (
      result.output_path ||
      result.sarscape_ready_dem_path ||
      (result.plan as Record<string, unknown> | undefined)?.sarscape_ready_dem_path ||
      (result.plan as Record<string, unknown> | undefined)?.output_path ||
      result.results_path
    ) as string | undefined;

    if (outputPath && typeof outputPath === "string" && outputPath.trim().length > 0) {
      return t("mapWorkbench.helpers.conversionCompletePath", { path: outputPath });
    }
    return t("mapWorkbench.helpers.conversionComplete");
  }

  return "";
}

/**
 * 格式化精密轨道下载结果行
 */
export function orbitDownloadResultLine(
  result: Record<string, unknown> | null | undefined,
  sceneCount: number
): string {
  if (result && result.ok === true) {
    return t("mapWorkbench.helpers.orbitDownloadsSubmitted", { scenes: sceneCount });
  }
  return formatToolResultError(result, t("mapWorkbench.helpers.orbitDownloadFailed"));
}

/**
 * 格式化 DEM 下载启动结果行
 */
export function demStartResultLine(
  result: Record<string, unknown> | null | undefined,
  planningLine: string = t("mapWorkbench.helpers.demTilesPlanned")
): string {
  if (result && result.ok === true) {
    return planningLine;
  }
  return formatToolResultError(result, t("mapWorkbench.helpers.demDownloadNotStarted"));
}

export const STALE_SEARCH_BATCH_AGE_MS = 24 * 60 * 60 * 1000;

export interface StaleBatchBannerState {
  searching: boolean;
  isSearching: boolean;
  deliveryLoading: boolean;
  sourceViewLoading: boolean;
  sourceViewError: boolean;
  hasLastErrorWithBatch: boolean;
  nonBatchScenesActive?: boolean;
  scientificMode: string;
  activeResourceId: string;
  activeSourceViewBatchId?: string | null;
  displayedBatchId?: string | null;
  headlineCount: number;
  staleAgeLabel: string | null;
}

/** The persisted source-view age is shown only for the batch actually displayed. */
export function shouldShowStaleBatchBanner(state: StaleBatchBannerState): boolean {
  return !state.searching
    && !state.isSearching
    && !state.deliveryLoading
    && !state.sourceViewLoading
    && !state.sourceViewError
    && !state.hasLastErrorWithBatch
    && !state.nonBatchScenesActive
    && state.scientificMode === "sar"
    && state.activeResourceId !== "atmospheric.gacos.ztd.v1"
    && state.activeResourceId !== "orbit.sentinel-1.poeorb.v1"
    && Boolean(state.activeSourceViewBatchId)
    && (!state.displayedBatchId || state.activeSourceViewBatchId === state.displayedBatchId)
    && state.headlineCount > 0
    && state.staleAgeLabel !== null;
}

export function staleSearchBatchAgeDays(
  searchedAt?: string | null,
  now: Date = new Date()
): number | null {
  if (!searchedAt || typeof searchedAt !== "string" || !searchedAt.trim()) {
    return null;
  }
  const d = new Date(searchedAt);
  if (isNaN(d.getTime())) {
    return null;
  }
  const ageMs = now.getTime() - d.getTime();
  if (ageMs < STALE_SEARCH_BATCH_AGE_MS) {
    return null;
  }
  return Math.max(1, Math.floor(ageMs / STALE_SEARCH_BATCH_AGE_MS));
}

export function staleSearchBatchAgeLabel(
  searchedAt?: string | null,
  now: Date = new Date()
): string | null {
  const days = staleSearchBatchAgeDays(searchedAt, now);
  if (days === null) return null;
  return t("mapWorkbench.helpers.staleDaysAgo", { days });
}

/**
 * 依据实际渲染的控件动态计算条件栏分组 4 标题（W5-3a-F2b）
 * - 仅 Polarization 时显示 "Polarization"
 * - 仅轨道/分幅时显示 "轨道 / Frame"
 * - 两者兼有时显示 "轨道 / Frame / Polarization"
 * - 兜底默认显示 "轨道 / Frame"
 */
export function groupOrbitTitle(
  profile?: {
    flightDirection?: boolean;
    relativeOrbit?: unknown;
    path?: unknown;
    frame?: unknown;
    polarization?: unknown;
  } | null
): string {
  if (!profile) {
    return t("mapWorkbench.helpers.orbitGroup");
  }

  const hasOrbitOrFrame = Boolean(
    profile.flightDirection ||
    profile.relativeOrbit ||
    profile.path ||
    profile.frame
  );
  const hasPolarization = Boolean(profile.polarization);

  if (hasOrbitOrFrame && hasPolarization) {
    return t("mapWorkbench.helpers.orbitPolarizationGroup");
  }
  if (hasPolarization) {
    return t("mapWorkbench.helpers.polarizationGroup");
  }
  return t("mapWorkbench.helpers.orbitGroup");
}
