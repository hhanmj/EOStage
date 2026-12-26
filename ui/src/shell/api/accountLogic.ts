import { t } from "../../i18n/index.ts";
import type { AccountId, AccountState } from "./types.ts";

export interface AccountMeta {
  id: AccountId;
  name_zh: string;
  description_zh: string;
  canLogin: boolean;
  canClear: boolean;
  note_zh?: string;
}

/** Descriptions are getters so they follow the active locale at read time. */
export const ACCOUNT_METAS: AccountMeta[] = [
  {
    id: "cdse",
    name_zh: "Copernicus Data Space (CDSE)",
    get description_zh() { return t("accounts.providers.cdseDescription"); },
    canLogin: true,
    canClear: false,
  },
  {
    id: "earthdata",
    name_zh: "NASA Earthdata (ASF DAAC)",
    get description_zh() { return t("accounts.providers.earthdataDescription"); },
    canLogin: true,
    canClear: true,
  },
  {
    id: "bhoonidhi",
    name_zh: "ISRO Bhoonidhi Portal",
    get description_zh() { return t("accounts.providers.bhoonidhiDescription"); },
    canLogin: true,
    canClear: false,
  },
  {
    id: "usgs_m2m",
    name_zh: "USGS EarthExplorer / M2M",
    get description_zh() { return t("accounts.providers.usgsDescription"); },
    canLogin: true,
    canClear: false,
  },
  {
    id: "mpc",
    name_zh: "Microsoft Planetary Computer (MPC)",
    get description_zh() { return t("accounts.providers.mpcDescription"); },
    canLogin: false,
    canClear: false,
    get note_zh() { return t("accounts.providers.mpcNote"); },
  },
  {
    id: "opentopography",
    name_zh: "OpenTopography",
    get description_zh() { return t("accounts.providers.opentopographyDescription"); },
    canLogin: true,
    canClear: true,
    get note_zh() { return t("accounts.providers.opentopographyNote"); },
  },
];

export function getAccountStateLabel(state: AccountState): string {
  switch (state) {
    case "logged_in":
      return t("accounts.valid");
    case "login_required":
      return t("accounts.status.unverified");
    case "credentials_missing":
      return t("accounts.status.notConfigured");
    case "service_unavailable":
      return t("accounts.status.unreachable");
    case "not_required":
      return t("accounts.status.notRequired");
    default:
      return t("accounts.status.unknown");
  }
}

export function orderAccountsForSettings<T extends AccountMeta>(accounts: T[]): T[] {
  return [...accounts.filter((account) => account.canLogin), ...accounts.filter((account) => !account.canLogin)];
}

export function filterRenderedAccounts<T extends AccountId | { id: AccountId }>(accounts: T[]): T[] {
  // 严格过滤掉 gacos 等无需在账号管理页呈现为可配置独立卡片的项
  return accounts.filter((item) => (typeof item === "string" ? item !== "gacos" : item.id !== "gacos"));
}

export function isDemTaskConvertingPhase(
  task: {
    status: string;
    category?: string;
    task_type?: string | null;
    done_bytes: number;
    total_bytes?: number | null;
    source_total_bytes?: number | null;
    bytes_per_second?: number;
    network_bytes_received?: number | null;
    approved_worker_operation?: string | null;
    dem_convert_enabled?: boolean | null;
    active_progress?: {
      without_progress: number;
      transferring: number;
      idle: number;
      waiting: number;
      post_processing?: boolean;
    } | null;
    items_count?: number;
    completed_items_count?: number;
    scene_items?: Array<{
      status: string;
      done_bytes: number;
      total_bytes?: number | null;
    }> | null;
    frozen_search_params?: object | null;
  },
  loadedSceneItems?: readonly {
    status: string;
    done_bytes: number;
    total_bytes?: number | null;
  }[] | null,
): boolean {
  if (task.status !== "running" || task.category !== "dem_convert") {
    return false;
  }
  // Pure local DEM conversion tasks never download tiles; always show "转换中".
  if (
    task.approved_worker_operation === "dem_convert" ||
    task.task_type === "local_dem_convert"
  ) {
    return true;
  }
  const frozen = task.frozen_search_params as
    | {
        dem_convert_to_wgs84_ellipsoid?: boolean;
        dem_export_sarscape?: boolean;
      }
    | null
    | undefined;
  // Raw-only online DEM downloads without conversion never enter "转换中".
  if (
    task.dem_convert_enabled === false ||
    (frozen &&
      frozen.dem_convert_to_wgs84_ellipsoid === false &&
      frozen.dem_export_sarscape === false)
  ) {
    return false;
  }
  // Authoritative backend phase signal: `active_progress.post_processing` is
  // set ONLY when the worker explicitly emits `DemTransferEvent::PostProcessingStarted`
  // for local GDAL/geoid/SARscape conversion or antimeridian window merge.
  // Never infer conversion from `active_progress.idle > 0 && network_bytes_received > 0`,
  // which false-triggers during <1s tile rate-window warmups and inter-tile boundaries.
  if (task.active_progress) {
    return task.active_progress.post_processing === true;
  }
  const hasActiveSpeed =
    typeof task.bytes_per_second === "number" &&
    Number.isFinite(task.bytes_per_second) &&
    task.bytes_per_second > 0;
  if (hasActiveSpeed) {
    return false;
  }
  const items =
    loadedSceneItems && loadedSceneItems.length > 0
      ? loadedSceneItems
      : task.scene_items && task.scene_items.length > 0
        ? task.scene_items
        : [];
  const runningItems = items.filter((item) => item.status === "running");
  if (runningItems.length > 0) {
    return runningItems.every(
      (item) =>
        typeof item.total_bytes === "number" &&
        item.total_bytes > 0 &&
        item.done_bytes >= item.total_bytes,
    );
  }
  const effectiveTotal =
    typeof task.total_bytes === "number" && task.total_bytes > 0
      ? task.total_bytes
      : typeof task.source_total_bytes === "number" && task.source_total_bytes > 0
        ? task.source_total_bytes
        : null;
  if (effectiveTotal !== null && task.done_bytes >= effectiveTotal) {
    return true;
  }
  if (
    typeof task.items_count === "number" &&
    task.items_count > 0 &&
    typeof task.completed_items_count === "number" &&
    task.completed_items_count >= task.items_count
  ) {
    return true;
  }
  return false;
}

export function getTaskRunningLabel(category?: string, converting?: boolean): string {
  if (category === "dem_convert") {
    return converting === false
      ? t("downloads.status.downloading")
      : t("downloads.status.converting");
  }
  return t("downloads.status.downloading");
}
