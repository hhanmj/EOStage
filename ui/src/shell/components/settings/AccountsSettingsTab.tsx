import React, { useCallback, useEffect, useRef, useState } from "react";
import { useI18n, type MessageKey } from "@/i18n";
import {
  AlertCircle,
  AlertTriangle,
  ArrowUpRight,
  CheckCircle2,
  ChevronDown,
  ExternalLink,
  Eye,
  EyeOff,
  Globe,
  KeyRound,
  Loader2,
  RefreshCw,
  Trash2,
} from "lucide-react";
import type { AccountStatus, AccountId, AccountState } from "../../api/types.ts";
import {
  ACCOUNT_METAS,
  filterRenderedAccounts,
  orderAccountsForSettings,
  type AccountMeta,
} from "../../api/accountLogic.ts";
import { getAccountStatuses, isAccountStatusesWired, isFixtureBackend } from "../../api";
import { getDesktopShellBridge } from "@/lib/desktopShellBridge";
import {
  enqueueNetworkSettingsMutation,
  getNetworkSettings,
  queryOpenGeodata,
  saveNetworkSettings,
  type NetworkSettings,
  type NetworkSettingsInput,
} from "@/lib/bridge";
import { TIANDITU_TOKEN_UPDATED_EVENT } from "@/lib/mapRuntimeCredentials";
import { formatBridgeErrorValue } from "@/lib/bridgeErrorFormat";
import { useAutoSaveDraft } from "@/components/desktop/useAutoSaveDraft";
import { AccountPortalLinkButton } from "@/components/desktop/AccountPortalLinkButton";
import {
  GEE_QUOTA_CONFIGURATION_URL,
  formatLocalizedGeeTierLabel,
  geeQuotaStatus,
  type GeeQuotaStatusResponse,
} from "@/lib/geeCloudSuiteClient";
import { useDelayedFlag, useFullTurnSpin } from "@/hooks/useLoadingPrimitives";
import { emitTopToast } from "@/components/ui/TopCenterToast";
import { setAccountVerificationFailed } from "@/lib/dataSourceCatalogLogic";
import { ClmsEgmsCredentialCard } from "@/components/settings/ClmsEgmsCredentialCard";
import { CdsApiKeyCredentialCard } from "@/components/settings/CdsApiKeyCredentialCard";

function formatQuotaHours(hours: number): string {
  if (!Number.isFinite(hours)) return "0";
  if (Number.isInteger(hours)) return String(hours);
  const oneDec = Math.round(hours * 10) / 10;
  if (Math.abs(hours - oneDec) < 1e-4) {
    return Number.isInteger(oneDec) ? String(oneDec) : oneDec.toFixed(1);
  }
  return Number(hours.toFixed(2)).toString();
}

function isValidGeeQuotaSnapshot(val: unknown): val is GeeQuotaStatusResponse {
  return Boolean(
    val &&
      typeof val === "object" &&
      typeof (val as GeeQuotaStatusResponse).configured === "boolean" &&
      typeof (val as GeeQuotaStatusResponse).account_tier === "string" &&
      (val as GeeQuotaStatusResponse).cloud_monitoring &&
      typeof (val as GeeQuotaStatusResponse).cloud_monitoring === "object" &&
      (val as GeeQuotaStatusResponse).local_ledger &&
      typeof (val as GeeQuotaStatusResponse).local_ledger === "object"
  );
}

function openExternalUrlSafe(url: string): void {
  try {
    const bridge = getDesktopShellBridge();
    const openFn = bridge?.application?.openExternalUrl;
    if (typeof openFn === "function") {
      Promise.resolve(openFn(url))
        .then((res) => {
          if (
            res &&
            typeof res === "object" &&
            "ok" in res &&
            (res as { ok?: boolean }).ok === false &&
            typeof window !== "undefined"
          ) {
            window.open(url, "_blank", "noopener,noreferrer");
          }
        })
        .catch(() => {
          if (typeof window !== "undefined") {
            window.open(url, "_blank", "noopener,noreferrer");
          }
        });
      return;
    }
  } catch {
    // Desktop shell bridge is unregistered in browser or unit-test environments
  }
  if (typeof window !== "undefined") {
    window.open(url, "_blank", "noopener,noreferrer");
  }
}

export interface AccountsSettingsTabProps {
  cdsePanel?: React.ReactNode;
  earthdataPanel?: React.ReactNode;
  bhoonidhiPanel?: React.ReactNode;
  usgsPanel?: React.ReactNode;
  companionSetupNotice?: boolean;
}

const GEE_SECRET_MASK = "••••••••••••••••••••••••••••••••";

const PROVIDER_CHANNEL_COVERAGE: Record<string, { count: number; summary: string }> = {
  cdse: {
    count: 3,
    summary: "Sentinel-2 (L2A / L1C)、Sentinel-3 多载荷与 Copernicus POD 轨道官方直连",
  },
  earthdata: {
    count: 13,
    summary: "Sentinel-1 全系列（含 SLC Burst）、NISAR L（9 级产品）、OPERA DISP / RTC-S1、ARIA GUNW、ALOS-1/2、SEASAT、ASTER/NISAR DEM、IGS GIM",
  },
  bhoonidhi: {
    count: 5,
    summary: "NISAR S-Band（8 级产品）、EOS-04 MRS L2B / 土壤湿度、ResourceSat LISS-4 与 IRS-1A 历史光学",
  },
  usgs_m2m: {
    count: 1,
    summary: "Landsat Collection 2 Level-2 官方原始 .tar 归档包",
  },
  opentopography: {
    count: 6,
    summary: "NASADEM、AW3D30（正高/椭球高）、SRTM GL1（正高/椭球高）、SRTM GL3（需 API Key）",
  },
  gacos: {
    count: 1,
    summary: "全球对流层天顶总延迟 ZTD 大气相位屏改正产品（需通知邮箱）",
  },
  gee: {
    count: 14,
    summary: "公共 STAC 与 13 个云端数据集免账号检索 · 官方裁剪下载需配置 Project ID 与凭据",
  },
  mpc: {
    count: 8,
    summary: "HLS L30/S30、Sentinel-1 RTC、ESA WorldCover、JRC 地表水体、ALOS 镶嵌、MODIS NDVI、Sentinel-5P（另供 S2/Landsat 免密备用）",
  },
};

export const OPEN_DIRECT_EXTRA_SOURCES: Array<{
  id: string;
  name: string;
  count: number;
  url: string;
  detail: string;
}> = [
  {
    id: "aws_cop_dem",
    name: "Copernicus DEM AWS Open Data",
    count: 2,
    url: "https://registry.opendata.aws/copernicus-dem/",
    detail: "GLO-30 (30m) / GLO-90 (90m) 云原生 COG 公开瓦片",
  },
  {
    id: "fabdem",
    name: "FABDEM V1-2 全球裸地高程",
    count: 1,
    url: "https://data.bris.ac.uk/data/dataset/s5hqmjcdj8yo2ibzi9b4ew3sn",
    detail: "University of Bristol / Fathom 30m 去除林冠建筑裸地高程",
  },
  {
    id: "gem15",
    name: "Google GEM-15 全球高程",
    count: 2,
    url: "https://developers.google.com/earth-engine/datasets/catalog/projects_climate-and-sustainability_assets_gem-15_v1",
    detail: "GEM-15 DTM 裸地正高与 DSM 地表正高 15m 公开 COG 瓦片",
  },
  {
    id: "copernicus_pod",
    name: "Copernicus POD 哨兵精密轨道服务",
    count: 1,
    url: "https://dataspace.copernicus.eu/explore-data/data-collections/sentinel-data/sentinel-1",
    detail: "Sentinel-1 AUX_POEORB 精密定轨星历免密直连",
  },
  {
    id: "comet_licsar",
    name: "COMET-LiCSAR 全球干涉图门户",
    count: 1,
    url: "https://comet.nerc.ac.uk/COMET-LiCS-portal/",
    detail: "英国 NERC JASMIN 公开 Sentinel-1 干涉图与相干性产品",
  },
  {
    id: "arco_era5",
    name: "ARCO-ERA5 全球大气再分析",
    count: 1,
    url: "https://github.com/google-research/arco-era5",
    detail: "云原生 ERA5 小时级气象与水汽时间序列公开检索",
  },
  {
    id: "usgs_fdsn",
    name: "USGS FDSN 全球地震事件目录",
    count: 1,
    url: "https://earthquake.usgs.gov/fdsnws/event/1/",
    detail: "全球历史与实时发震时刻、震源机制及震中空间检索",
  },
  {
    id: "ngl_gnss",
    name: "Nevada Geodetic Lab (NGL) GNSS",
    count: 1,
    url: "https://geodesy.unr.edu/",
    detail: "全球连续运行 GNSS 基准站三维形变时间序列公开直连",
  },
  {
    id: "global_xyz_tiles",
    name: "全球多源在线高清影像与地形底图",
    count: 1,
    url: "https://livingatlas.arcgis.com/wayback/",
    detail: "聚合多组免密钥卫星、地形与行政区划在线瓦片源",
  },
  {
    id: "aws_sentinel1_grd",
    name: "Sentinel-1 GRD (AWS Open Data)",
    count: 1,
    url: "https://registry.opendata.aws/sentinel-1/",
    detail: "Element 84 STAC 与 AWS S3 eu-central-1 免账号哨兵1号 GRD COG 直连",
  },
  {
    id: "noaa_aws_weather",
    name: "NOAA GFS / GOES 气象卫星 (AWS Open Data)",
    count: 1,
    url: "https://registry.opendata.aws/noaa-gfs-bdp-pds/",
    detail: "AWS S3 免账号 NOAA GFS 0.25° .idx 分片子集与 GOES ABI NetCDF 观测",
  },
  {
    id: "overture_maps",
    name: "Overture Maps 全球开源矢量 (AWS Open Data)",
    count: 1,
    url: "https://overturemaps.org/",
    detail: "Overture STAC 与 AWS S3 GeoParquet 全球建筑/道路/兴趣点按区直连",
  },
  {
    id: "gem_active_faults",
    name: "GEM 全球活动断层参考层 (GAF-DB)",
    count: 1,
    url: "https://github.com/GEMScienceTools/gem-global-active-faults",
    detail: "GEM Foundation 协调全球 13,600+ 活动断层矢量与滑移速率 (CC BY-SA 4.0) 公开直连",
  },
];

export type AccountMonitoringPlatformId = AccountId | "gee" | "tianditu";
export type AccountMonitoringTier =
  | "static_local"
  | "session_oauth"
  | "strict_rate_limited";

export const ACCOUNT_AUTH_INVALIDATED_EVENT = "eostage:account-auth-invalidated";
export const DEFAULT_SESSION_ACCOUNT_MONITORING_TTL_MS = 5 * 60 * 1000;

export interface CredentialsChangedEventDetail {
  accountId?: AccountMonitoringPlatformId | null;
}

function extractCredentialsChangedAccountId(event?: Event): AccountMonitoringPlatformId | null {
  const raw = (event as CustomEvent<CredentialsChangedEventDetail> | undefined)?.detail?.accountId;
  return typeof raw === "string" && raw.trim().length > 0
    ? (raw.trim() as AccountMonitoringPlatformId)
    : null;
}

function dispatchCredentialsChangedEvent(accountId?: AccountMonitoringPlatformId | null): void {
  if (typeof window === "undefined") return;
  const EventCtor =
    typeof window.CustomEvent === "function" ? window.CustomEvent : CustomEvent;
  window.dispatchEvent(
    new EventCtor<CredentialsChangedEventDetail>(
      "eostage:credentials-changed",
      accountId ? { detail: { accountId } } : undefined,
    ),
  );
}

export function getAccountMonitoringTier(
  accountId: AccountMonitoringPlatformId,
): AccountMonitoringTier {
  switch (accountId) {
    case "bhoonidhi":
      return "strict_rate_limited";
    case "earthdata":
    case "cdse":
    case "usgs_m2m":
    case "gee":
      return "session_oauth";
    case "tianditu":
    case "opentopography":
    case "gacos":
    case "mpc":
    default:
      return "static_local";
  }
}

let sessionAccountMonitoringTtlMs = DEFAULT_SESSION_ACCOUNT_MONITORING_TTL_MS;

export function setAccountsMonitoringTtlForTests(ttlMs: number): void {
  sessionAccountMonitoringTtlMs =
    Number.isFinite(ttlMs) && ttlMs >= 0 ? ttlMs : DEFAULT_SESSION_ACCOUNT_MONITORING_TTL_MS;
}

export function getAccountsMonitoringTtlMs(): number {
  return sessionAccountMonitoringTtlMs;
}

export interface AccountsSettingsSnapshotCache {
  statuses: Record<string, AccountStatus>;
  passiveAuthFailed: Record<string, boolean>;
  wired: boolean;
  gacosEmail: string;
  savedTiandituToken: string;
  geeConfigured: boolean;
  geeProjectId: string;
  geeAuthMode: "service_account" | "oauth_token";
  geeClientEmail: string | null;
  geeSecretMasked: boolean;
  geeQuota: GeeQuotaStatusResponse | null;
}

interface AccountsMonitoringRuntimeMeta {
  tiandituStaticHydrated: boolean;
  pendingTiandituSaves: number;
  gacosStaticHydrated: boolean;
  statusesFetchedAtMs: number;
  statusesInvalidated: boolean;
  statusesInFlight: Promise<void> | null;
  geeFetchedAtMs: number;
  geeInvalidated: boolean;
  geeInFlight: Promise<void> | null;
  geeMutationEpoch: number;
  geeForceQueued: boolean;
  startupPrewarmed: boolean;
  startupPrewarmPromise: Promise<void> | null;
}

const NO_BRIDGE_CACHE_SCOPE: unique symbol = Symbol("no-desktop-shell-bridge");

function createEmptyAccountsSettingsCache(): AccountsSettingsSnapshotCache {
  return {
    statuses: {},
    passiveAuthFailed: {},
    wired: true,
    gacosEmail: "",
    savedTiandituToken: "",
    geeConfigured: false,
    geeProjectId: "",
    geeAuthMode: "service_account",
    geeClientEmail: null,
    geeSecretMasked: false,
    geeQuota: null,
  };
}

function createEmptyAccountsMonitoringMeta(): AccountsMonitoringRuntimeMeta {
  return {
    tiandituStaticHydrated: false,
    pendingTiandituSaves: 0,
    gacosStaticHydrated: false,
    statusesFetchedAtMs: 0,
    statusesInvalidated: false,
    statusesInFlight: null,
    geeFetchedAtMs: 0,
    geeInvalidated: false,
    geeInFlight: null,
    geeMutationEpoch: 0,
    geeForceQueued: false,
    startupPrewarmed: false,
    startupPrewarmPromise: null,
  };
}

function resolveAccountsCacheScope(): unknown {
  try {
    return getDesktopShellBridge();
  } catch {
    if (typeof window !== "undefined") {
      const tauriInvoke = (window as unknown as { __TAURI_INTERNALS__?: { invoke?: unknown } })
        .__TAURI_INTERNALS__?.invoke;
      if (tauriInvoke) return tauriInvoke;
    }
    return NO_BRIDGE_CACHE_SCOPE;
  }
}

let accountsCacheScope: unknown = NO_BRIDGE_CACHE_SCOPE;
let accountsCacheHydrated = false;
let accountsCacheState: AccountsSettingsSnapshotCache = createEmptyAccountsSettingsCache();
let accountsMonitoringMeta: AccountsMonitoringRuntimeMeta = createEmptyAccountsMonitoringMeta();
let globalCredentialsListenersBound = false;

function ensureScopedAccountsCache(): AccountsSettingsSnapshotCache {
  const currentScope = resolveAccountsCacheScope();
  if (accountsCacheScope !== currentScope) {
    accountsCacheScope = currentScope;
    accountsCacheHydrated = false;
    accountsCacheState = createEmptyAccountsSettingsCache();
    accountsMonitoringMeta = createEmptyAccountsMonitoringMeta();
  }
  return accountsCacheState;
}

function ensureScopedMonitoringMeta(): AccountsMonitoringRuntimeMeta {
  ensureScopedAccountsCache();
  return accountsMonitoringMeta;
}

function isSessionStatusesFresh(meta: AccountsMonitoringRuntimeMeta): boolean {
  return (
    meta.statusesFetchedAtMs > 0 &&
    !meta.statusesInvalidated &&
    Date.now() - meta.statusesFetchedAtMs < sessionAccountMonitoringTtlMs
  );
}

function isGeeStatusFresh(meta: AccountsMonitoringRuntimeMeta): boolean {
  return (
    meta.geeFetchedAtMs > 0 &&
    !meta.geeInvalidated &&
    Date.now() - meta.geeFetchedAtMs < sessionAccountMonitoringTtlMs
  );
}

function updateAccountsSettingsCache(
  patch: Partial<AccountsSettingsSnapshotCache>,
  expectedScope: unknown = resolveAccountsCacheScope(),
): void {
  const currentScope = resolveAccountsCacheScope();
  if (currentScope !== expectedScope) return;
  const target = ensureScopedAccountsCache();
  accountsCacheState = {
    ...target,
    ...patch,
    ...(patch.statuses ? { statuses: { ...patch.statuses } } : {}),
    ...(patch.passiveAuthFailed
      ? { passiveAuthFailed: { ...patch.passiveAuthFailed } }
      : {}),
  };
  accountsCacheHydrated = true;
}

export function resetAccountsSettingsTabCache(): void {
  accountsCacheScope = resolveAccountsCacheScope();
  accountsCacheHydrated = false;
  accountsCacheState = createEmptyAccountsSettingsCache();
  accountsMonitoringMeta = createEmptyAccountsMonitoringMeta();
  sessionAccountMonitoringTtlMs = DEFAULT_SESSION_ACCOUNT_MONITORING_TTL_MS;
  for (const id of ["bhoonidhi", "earthdata", "cdse", "usgs_m2m", "gee", "opentopography", "gacos"]) {
    setAccountVerificationFailed(id, false);
  }
}

export function getAccountsSettingsTabCacheSnapshot(): AccountsSettingsSnapshotCache {
  const current = ensureScopedAccountsCache();
  return {
    ...current,
    statuses: { ...current.statuses },
    passiveAuthFailed: { ...current.passiveAuthFailed },
  };
}

export interface SyncAccountsCacheOptions {
  force?: boolean;
  includeStaticLocal?: boolean;
  onlySessionStatuses?: boolean;
  onlyGeeStatus?: boolean;
}

async function fetchScopedAccountStatuses(scopeAtStart: unknown, force: boolean): Promise<void> {
  if (resolveAccountsCacheScope() !== scopeAtStart) return;
  const meta = ensureScopedMonitoringMeta();
  if (!force && isSessionStatusesFresh(meta)) return;
  if (meta.statusesInFlight) {
    await meta.statusesInFlight;
    return;
  }
  const isWired = isAccountStatusesWired();
  updateAccountsSettingsCache({ wired: isWired }, scopeAtStart);
  if (!isWired) {
    meta.statusesFetchedAtMs = Date.now();
    meta.statusesInvalidated = false;
    return;
  }
  const run = getAccountStatuses()
    .then((list) => {
      if (resolveAccountsCacheScope() !== scopeAtStart) return;
      const map: Record<string, AccountStatus> = {};
      for (const item of list) map[item.account_id] = item;
      const current = ensureScopedAccountsCache();
      const cleanedPassive = { ...current.passiveAuthFailed };
      for (const [accId, status] of Object.entries(map)) {
        if (status.state === "credentials_missing") {
          delete cleanedPassive[accId];
        }
      }
      const nextPatch: Partial<AccountsSettingsSnapshotCache> = {
        wired: true,
        statuses: map,
        passiveAuthFailed: cleanedPassive,
      };
      if (!map.gacos || map.gacos.state === "credentials_missing") {
        nextPatch.gacosEmail = "";
        ensureScopedMonitoringMeta().gacosStaticHydrated = true;
      }
      const scopedMeta = ensureScopedMonitoringMeta();
      scopedMeta.statusesFetchedAtMs = Date.now();
      scopedMeta.statusesInvalidated = false;
      updateAccountsSettingsCache(nextPatch, scopeAtStart);
    })
    .catch(() => {
      if (resolveAccountsCacheScope() !== scopeAtStart) return;
      updateAccountsSettingsCache({ wired: false }, scopeAtStart);
    })
    .finally(() => {
      if (resolveAccountsCacheScope() === scopeAtStart) {
        ensureScopedMonitoringMeta().statusesInFlight = null;
      }
    });
  meta.statusesInFlight = run;
  await run;
}

function bumpScopedGeeMutationEpoch(expectedScope: unknown = resolveAccountsCacheScope()): number {
  if (resolveAccountsCacheScope() !== expectedScope) {
    return ensureScopedMonitoringMeta().geeMutationEpoch;
  }
  const meta = ensureScopedMonitoringMeta();
  meta.geeMutationEpoch += 1;
  meta.geeInvalidated = true;
  if (meta.geeInFlight) {
    meta.geeForceQueued = true;
  }
  return meta.geeMutationEpoch;
}

async function fetchScopedGeeStatus(scopeAtStart: unknown, force: boolean): Promise<void> {
  if (resolveAccountsCacheScope() !== scopeAtStart) return;
  const meta = ensureScopedMonitoringMeta();
  if (!force && isGeeStatusFresh(meta)) return;
  if (meta.geeInFlight) {
    if (force) {
      meta.geeForceQueued = true;
      meta.geeInvalidated = true;
    }
    await meta.geeInFlight;
    return;
  }
  const run = (async () => {
    try {
      while (resolveAccountsCacheScope() === scopeAtStart) {
        const loopMeta = ensureScopedMonitoringMeta();
        loopMeta.geeForceQueued = false;
        const requestEpoch = loopMeta.geeMutationEpoch;
        let res: any = null;
        try {
          res = await queryOpenGeodata({ dataset: "gee_account_status" });
        } catch {
          // ignore in browser fixture mode
        }
        if (resolveAccountsCacheScope() !== scopeAtStart) break;
        const afterMeta = ensureScopedMonitoringMeta();
        if (afterMeta.geeMutationEpoch !== requestEpoch || afterMeta.geeForceQueued) {
          if (afterMeta.geeForceQueued) {
            continue;
          }
          break;
        }
        if (res && res.ok) {
          const isCfg = Boolean(res.configured ?? res.gee_ready);
          const current = ensureScopedAccountsCache();
          const nextPassive = { ...current.passiveAuthFailed };
          if (!isCfg) {
            delete nextPassive.gee;
          }
          afterMeta.geeFetchedAtMs = Date.now();
          afterMeta.geeInvalidated = false;
          updateAccountsSettingsCache(
            {
              geeConfigured: isCfg,
              geeSecretMasked: isCfg ? true : current.geeSecretMasked,
              geeProjectId:
                res.project_id !== undefined && res.project_id !== null && String(res.project_id).length > 0
                  ? String(res.project_id)
                  : isCfg
                    ? current.geeProjectId
                    : "",
              geeAuthMode:
                res.auth_mode === "oauth_token" || res.auth_mode === "service_account"
                  ? res.auth_mode
                  : current.geeAuthMode,
              geeClientEmail: isCfg && res.client_email ? String(res.client_email) : null,
              passiveAuthFailed: nextPassive,
              ...(!isCfg ? { geeQuota: null } : {}),
            },
            scopeAtStart,
          );
          if (isCfg) {
            try {
              const qs = await geeQuotaStatus(false);
              if (
                resolveAccountsCacheScope() === scopeAtStart &&
                ensureScopedMonitoringMeta().geeMutationEpoch === requestEpoch &&
                !ensureScopedMonitoringMeta().geeForceQueued &&
                isValidGeeQuotaSnapshot(qs)
              ) {
                updateAccountsSettingsCache({ geeQuota: qs }, scopeAtStart);
              }
            } catch {
              // ignore quota fetch errors during background sync
            }
          }
        }
        if (!ensureScopedMonitoringMeta().geeForceQueued) {
          break;
        }
      }
    } finally {
      if (resolveAccountsCacheScope() === scopeAtStart) {
        ensureScopedMonitoringMeta().geeInFlight = null;
      }
    }
  })();
  meta.geeInFlight = run;
  await run;
}

async function fetchScopedStaticTiandituAndGacos(scopeAtStart: unknown, force: boolean): Promise<void> {
  if (resolveAccountsCacheScope() !== scopeAtStart) return;
  const meta = ensureScopedMonitoringMeta();
  const tasks: Promise<void>[] = [];
  if (force || !meta.tiandituStaticHydrated) {
    tasks.push(
      enqueueNetworkSettingsMutation(async () => {
        if (resolveAccountsCacheScope() !== scopeAtStart) return;
        try {
          const net = await getNetworkSettings();
          if (resolveAccountsCacheScope() !== scopeAtStart) return;
          if (net && net.ok) {
            const persistedToken =
              typeof net.tianditu_token === "string" ? net.tianditu_token.trim() : "";
            const scopedMeta = ensureScopedMonitoringMeta();
            if (scopedMeta.pendingTiandituSaves === 0) {
              scopedMeta.tiandituStaticHydrated = true;
            }
            updateAccountsSettingsCache({ savedTiandituToken: persistedToken }, scopeAtStart);
          }
        } catch {
          // ignore in browser fixture mode
        }
      }),
    );
  }
  const snap = ensureScopedAccountsCache();
  if (
    (force || !meta.gacosStaticHydrated) &&
    snap.statuses.gacos &&
    snap.statuses.gacos.state !== "credentials_missing"
  ) {
    tasks.push(
      Promise.resolve(getDesktopShellBridge().credentials?.readForEdit("gacos_email"))
        .then((res) => {
          if (resolveAccountsCacheScope() !== scopeAtStart) return;
          ensureScopedMonitoringMeta().gacosStaticHydrated = true;
          if (res?.ok && typeof res.value === "string") {
            updateAccountsSettingsCache({ gacosEmail: res.value }, scopeAtStart);
          }
        })
        .catch(() => {}),
    );
  }
  await Promise.all(tasks);
}

export async function syncAccountsSettingsTabCache(
  options: SyncAccountsCacheOptions = {},
): Promise<void> {
  const scopeAtStart = resolveAccountsCacheScope();
  ensureGlobalAccountsCacheListeners();
  const force = options.force ?? true;
  const tasks: Promise<void>[] = [];
  if (!options.onlyGeeStatus) {
    tasks.push(fetchScopedAccountStatuses(scopeAtStart, force));
  }
  if (!options.onlySessionStatuses) {
    tasks.push(fetchScopedGeeStatus(scopeAtStart, force));
  }
  await Promise.all(tasks);
  if (options.includeStaticLocal) {
    await fetchScopedStaticTiandituAndGacos(scopeAtStart, false);
  }
}

export async function prewarmAccountsMonitoringOnStartup(): Promise<void> {
  const scopeAtStart = resolveAccountsCacheScope();
  ensureGlobalAccountsCacheListeners();
  const meta = ensureScopedMonitoringMeta();
  if (meta.startupPrewarmed) {
    if (meta.startupPrewarmPromise) {
      await meta.startupPrewarmPromise;
    }
    return;
  }
  meta.startupPrewarmed = true;
  const promise = syncAccountsSettingsTabCache({
    force: false,
    includeStaticLocal: true,
  }).finally(() => {
    if (resolveAccountsCacheScope() === scopeAtStart) {
      ensureScopedMonitoringMeta().startupPrewarmPromise = null;
    }
  });
  meta.startupPrewarmPromise = promise;
  await promise;
}

function dispatchPassiveAuthEvent(
  accountId: AccountMonitoringPlatformId | undefined,
  outcome: "auth_failed" | "auth_ok",
): void {
  if (typeof window === "undefined") return;
  const EventCtor =
    typeof window.CustomEvent === "function" ? window.CustomEvent : CustomEvent;
  const tier = accountId ? getAccountMonitoringTier(accountId) : "session_oauth";
  window.dispatchEvent(
    new EventCtor(ACCOUNT_AUTH_INVALIDATED_EVENT, {
      detail: { accountId: accountId ?? null, tier, outcome },
    }),
  );
}

export function notifyAccountPassiveAuthOutcome(
  accountId: AccountMonitoringPlatformId,
  outcome: "auth_failed" | "auth_ok",
): void {
  const scopeAtCall = resolveAccountsCacheScope();
  const tier = getAccountMonitoringTier(accountId);
  const current = ensureScopedAccountsCache();
  if (outcome === "auth_ok") {
    setAccountVerificationFailed(accountId, false);
    if (current.passiveAuthFailed[accountId]) {
      const nextPassive = { ...current.passiveAuthFailed };
      delete nextPassive[accountId];
      updateAccountsSettingsCache({ passiveAuthFailed: nextPassive }, scopeAtCall);
    }
    dispatchPassiveAuthEvent(accountId, "auth_ok");
    return;
  }

  setAccountVerificationFailed(accountId, true);
  const wasConfigured =
    accountId === "gee"
      ? current.geeConfigured
      : accountId === "tianditu"
        ? current.savedTiandituToken.length > 0
        : Boolean(
            current.statuses[accountId] &&
              current.statuses[accountId]!.state !== "credentials_missing",
          );
  if (wasConfigured) {
    updateAccountsSettingsCache(
      {
        passiveAuthFailed: {
          ...current.passiveAuthFailed,
          [accountId]: true,
        },
      },
      scopeAtCall,
    );
  }

  // Strictly rate-limited platforms (ISRO Bhoonidhi): NEVER trigger active probes or status polling.
  if (tier === "strict_rate_limited" || tier === "static_local") {
    dispatchPassiveAuthEvent(accountId, "auth_failed");
    return;
  }

  // Session / OAuth platforms: mark stale and trigger silent background status refresh.
  const meta = ensureScopedMonitoringMeta();
  if (accountId === "gee") {
    meta.geeInvalidated = true;
  } else {
    meta.statusesInvalidated = true;
  }
  dispatchPassiveAuthEvent(accountId, "auth_failed");
  if (activeMountedAccountsTabsCount === 0) {
    void syncAccountsSettingsTabCache({
      force: true,
      onlyGeeStatus: accountId === "gee",
      onlySessionStatuses: accountId !== "gee",
    });
  }
}

export function notifyAccountAuthInvalidated(
  accountId?: AccountMonitoringPlatformId,
): void {
  if (accountId) {
    notifyAccountPassiveAuthOutcome(accountId, "auth_failed");
    return;
  }
  const meta = ensureScopedMonitoringMeta();
  meta.statusesInvalidated = true;
  meta.geeInvalidated = true;
  dispatchPassiveAuthEvent(undefined, "auth_failed");
  if (activeMountedAccountsTabsCount === 0) {
    void syncAccountsSettingsTabCache({ force: true });
  }
}

function ensureGlobalAccountsCacheListeners(): void {
  if (globalCredentialsListenersBound || typeof window === "undefined") return;
  globalCredentialsListenersBound = true;
  window.addEventListener(TIANDITU_TOKEN_UPDATED_EVENT, (event: Event) => {
    if (!accountsCacheHydrated || resolveAccountsCacheScope() !== accountsCacheScope) return;
    const custom = event as CustomEvent<{ token?: unknown }>;
    const nextToken = typeof custom?.detail?.token === "string" ? custom.detail.token.trim() : "";
    ensureScopedMonitoringMeta().tiandituStaticHydrated = true;
    updateAccountsSettingsCache({ savedTiandituToken: nextToken }, accountsCacheScope);
  });
  window.addEventListener("eostage:credentials-changed", (event: Event) => {
    if (!accountsCacheHydrated || resolveAccountsCacheScope() !== accountsCacheScope) return;
    const changedAccountId = extractCredentialsChangedAccountId(event);
    const meta = ensureScopedMonitoringMeta();
    if (!changedAccountId || (changedAccountId !== "gee" && changedAccountId !== "tianditu")) {
      meta.statusesInvalidated = true;
    }
    if (!changedAccountId || changedAccountId === "gee") {
      bumpScopedGeeMutationEpoch(accountsCacheScope);
    }
    if (!changedAccountId || changedAccountId === "gacos") {
      meta.gacosStaticHydrated = false;
    }
    if (changedAccountId) {
      setAccountVerificationFailed(changedAccountId, false);
      const nextPassive = { ...ensureScopedAccountsCache().passiveAuthFailed };
      delete nextPassive[changedAccountId];
      updateAccountsSettingsCache({ passiveAuthFailed: nextPassive }, accountsCacheScope);
    } else {
      for (const id of [
        "bhoonidhi",
        "earthdata",
        "cdse",
        "usgs_m2m",
        "gee",
        "opentopography",
        "gacos",
        "tianditu",
      ]) {
        setAccountVerificationFailed(id, false);
      }
      updateAccountsSettingsCache({ passiveAuthFailed: {} }, accountsCacheScope);
    }
    // When AccountsSettingsTab is currently unmounted, refresh the cache silently
    // so remounting renders the latest credential state on frame 0 without flash.
    if (activeMountedAccountsTabsCount === 0) {
      if (changedAccountId === "gee") {
        void syncAccountsSettingsTabCache({ force: true, onlyGeeStatus: true });
      } else if (changedAccountId === "tianditu") {
        // Tianditu token cache is already updated synchronously via TIANDITU_TOKEN_UPDATED_EVENT.
      } else if (changedAccountId) {
        void syncAccountsSettingsTabCache({ force: true, onlySessionStatuses: true });
      } else {
        void syncAccountsSettingsTabCache({ force: true });
      }
    }
  });
}

let activeMountedAccountsTabsCount = 0;

const GACOS_EMAIL_PATTERN = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

export function isValidGacosEmail(value: string): boolean {
  return GACOS_EMAIL_PATTERN.test(value.trim());
}

export function AccountsSettingsTab({ cdsePanel, earthdataPanel, bhoonidhiPanel, usgsPanel, companionSetupNotice = false }: AccountsSettingsTabProps) {
  const { locale, t } = useI18n();
  const initialCacheRef = useRef<AccountsSettingsSnapshotCache | null>(null);
  if (initialCacheRef.current === null) {
    initialCacheRef.current = getAccountsSettingsTabCacheSnapshot();
  }
  const initialCache = initialCacheRef.current;

  const [statuses, setStatuses] = useState<Record<string, AccountStatus>>(() => initialCache.statuses);
  const [passiveAuthFailed, setPassiveAuthFailed] = useState<Record<string, boolean>>(
    () => initialCache.passiveAuthFailed,
  );
  const [companionNoticeVisible, setCompanionNoticeVisible] = useState<boolean>(() => {
    if (companionSetupNotice) return true;
    if (typeof window === "undefined") return false;
    try {
      const flag = window.sessionStorage?.getItem("eostage:companion-credential-notice") === "1";
      if (flag) window.sessionStorage?.removeItem("eostage:companion-credential-notice");
      return flag;
    } catch {
      return false;
    }
  });
  const [expandedAccountIds, setExpandedAccountIds] = useState<Set<AccountId>>(() => {
    if (typeof window === "undefined") return new Set<AccountId>();
    const initial = new Set<AccountId>();
    const hash = window.location.hash;
    for (const candidate of ["cdse", "earthdata", "bhoonidhi", "usgs_m2m", "opentopography", "gacos"] as AccountId[]) {
      if (hash.includes(`expand=${candidate}`) || hash.includes(`scroll=${candidate}`) || hash.includes(`${candidate}-panel`)) {
        initial.add(candidate);
      }
    }
    return initial;
  });
  const [wired, setWired] = useState<boolean>(() => initialCache.wired);
  const [otgKey, setOtgKey] = useState("");
  const [otgDraftVisible, setOtgDraftVisible] = useState(false);
  const [otgBusy, setOtgBusy] = useState(false);
  const [otgError, setOtgError] = useState<string | null>(null);
  const [otgRevealed, setOtgRevealed] = useState<string | null>(null);
  const [otgRevealing, setOtgRevealing] = useState(false);

  const [gacosEmail, setGacosEmail] = useState<string>(() => initialCache.gacosEmail);
  const [gacosDirty, setGacosDirty] = useState(false);
  const [gacosBusy, setGacosBusy] = useState(false);
  const [gacosError, setGacosError] = useState<string | null>(null);

  const [geeExpanded, setGeeExpanded] = useState(() => {
    if (typeof window === "undefined") return false;
    return window.location.hash.includes("expand=gee") || window.location.hash.includes("scroll=gee");
  });
  const [geeConfigured, setGeeConfigured] = useState<boolean>(() => initialCache.geeConfigured);
  const [geeProjectId, setGeeProjectId] = useState<string>(() => initialCache.geeProjectId);
  const [geeAuthMode, setGeeAuthMode] = useState<"service_account" | "oauth_token">(() => initialCache.geeAuthMode);
  const [geeClientEmail, setGeeClientEmail] = useState<string | null>(() => initialCache.geeClientEmail);
  const [geeSecret, setGeeSecret] = useState("");
  const [geeSecretMasked, setGeeSecretMasked] = useState<boolean>(() => initialCache.geeSecretMasked);
  const [geeSecretRevealing, setGeeSecretRevealing] = useState(false);
  const [geeAction, setGeeAction] = useState<"save" | "verify" | "clear" | null>(null);
  const geeBusy = geeAction !== null;
  const [geeFeedback, setGeeFeedback] = useState<{ ok: boolean; message: string } | null>(null);
  const [geeQuota, setGeeQuota] = useState<GeeQuotaStatusResponse | null>(() => initialCache.geeQuota);
  const [geeRefreshingQuota, setGeeRefreshingQuota] = useState(false);
  const geeProjectDirtyRef = useRef(false);
  const geeAuthModeDirtyRef = useRef(false);
  const geeSecretDirtyRef = useRef(false);

  const [tiandituExpanded, setTiandituExpanded] = useState(() => {
    if (typeof window === "undefined") return false;
    return (
      window.location.hash.includes("expand=tianditu") ||
      window.location.hash.includes("scroll=tianditu") ||
      window.location.hash.includes("tianditu-panel")
    );
  });
  const [tiandituTokenDraft, setTiandituTokenDraft] = useState<string>(() => initialCache.savedTiandituToken);
  const [savedTiandituToken, setSavedTiandituToken] = useState<string>(() => initialCache.savedTiandituToken);
  const [showTiandituToken, setShowTiandituToken] = useState(false);
  const [savingTiandituToken, setSavingTiandituToken] = useState(false);
  const [tiandituTokenFeedback, setTiandituTokenFeedback] = useState<{
    kind: "success" | "error";
    message: string;
  } | null>(null);
  const accountsMountedRef = useRef(true);
  const tiandituDraftDirtyRef = useRef(false);
  const tiandituDraftRevisionRef = useRef(0);
  const pendingTiandituSavesRef = useRef(0);

  const showOtgRevealSpinner = useDelayedFlag(otgRevealing);
  const showOtgClearSpinner = useDelayedFlag(otgBusy);
  const showGacosClearSpinner = useDelayedFlag(gacosBusy);
  const { spinClass: geeQuotaSpinClass } = useFullTurnSpin(geeRefreshingQuota);
  const showGeeSecretSpinner = useDelayedFlag(geeSecretRevealing);
  const showGeeSaveSpinner = useDelayedFlag(geeAction === "save");
  const showGeeVerifySpinner = useDelayedFlag(geeAction === "verify");
  const showGeeClearSpinner = useDelayedFlag(geeAction === "clear");
  const showTiandituSaveSpinner = useDelayedFlag(savingTiandituToken);

  useEffect(() => {
    ensureGlobalAccountsCacheListeners();
    accountsMountedRef.current = true;
    activeMountedAccountsTabsCount += 1;
    return () => {
      accountsMountedRef.current = false;
      activeMountedAccountsTabsCount = Math.max(0, activeMountedAccountsTabsCount - 1);
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    const scopeAtMount = resolveAccountsCacheScope();
    const meta = ensureScopedMonitoringMeta();
    // Static local Tianditu token: hydrate once per scope (or if a cross-mount save is still queued),
    // never polling or re-fetching on ordinary page switches.
    if (meta.tiandituStaticHydrated && meta.pendingTiandituSaves === 0) {
      return () => {
        cancelled = true;
      };
    }
    void enqueueNetworkSettingsMutation(async () => {
      if (cancelled || !accountsMountedRef.current || resolveAccountsCacheScope() !== scopeAtMount) return;
      const latestMeta = ensureScopedMonitoringMeta();
      if (latestMeta.tiandituStaticHydrated && latestMeta.pendingTiandituSaves === 0) {
        const cachedToken = ensureScopedAccountsCache().savedTiandituToken;
        setSavedTiandituToken(cachedToken);
        if (!tiandituDraftDirtyRef.current) {
          setTiandituTokenDraft(cachedToken);
        }
        return;
      }
      try {
        const net = await getNetworkSettings();
        if (cancelled || !accountsMountedRef.current || resolveAccountsCacheScope() !== scopeAtMount) return;
        if (net && net.ok) {
          const persistedToken = typeof net.tianditu_token === "string" ? net.tianditu_token.trim() : "";
          if (ensureScopedMonitoringMeta().pendingTiandituSaves === 0) {
            ensureScopedMonitoringMeta().tiandituStaticHydrated = true;
          }
          updateAccountsSettingsCache({ savedTiandituToken: persistedToken }, scopeAtMount);
          setSavedTiandituToken(persistedToken);
          if (!tiandituDraftDirtyRef.current) {
            setTiandituTokenDraft(persistedToken);
          }
        }
      } catch {
        // ignore in browser fixture mode
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const scopeAtMount = resolveAccountsCacheScope();
    const onTokenUpdated = (event: Event) => {
      if (!accountsMountedRef.current) return;
      const custom = event as CustomEvent<{ token?: unknown }>;
      const nextToken = typeof custom?.detail?.token === "string" ? custom.detail.token.trim() : "";
      if (resolveAccountsCacheScope() === scopeAtMount) {
        ensureScopedMonitoringMeta().tiandituStaticHydrated = true;
      }
      updateAccountsSettingsCache({ savedTiandituToken: nextToken }, scopeAtMount);
      setSavedTiandituToken(nextToken);
      if (!tiandituDraftDirtyRef.current) {
        setTiandituTokenDraft(nextToken);
      }
    };
    window.addEventListener(TIANDITU_TOKEN_UPDATED_EVENT, onTokenUpdated);
    return () => {
      window.removeEventListener(TIANDITU_TOKEN_UPDATED_EVENT, onTokenUpdated);
    };
  }, []);

  const persistTiandituToken = useCallback(
    async (nextTokenRaw: string, isClearing = false) => {
      const nextToken = nextTokenRaw.trim();
      if (!isClearing && nextToken.length === 0) {
        if (accountsMountedRef.current) {
          setTiandituTokenFeedback({
            kind: "error",
            message: t("settings.network.tiandituInvalidEmpty"),
          });
        }
        return;
      }

      const scopeAtSubmit = resolveAccountsCacheScope();
      const submitRevision = tiandituDraftRevisionRef.current;
      pendingTiandituSavesRef.current += 1;
      ensureScopedMonitoringMeta().pendingTiandituSaves += 1;
      if (accountsMountedRef.current) {
        setSavingTiandituToken(true);
        setTiandituTokenFeedback(null);
      }

      await enqueueNetworkSettingsMutation(async () => {
        try {
          const fresh = await getNetworkSettings();
          if (!fresh || !fresh.ok) {
            if (accountsMountedRef.current) {
              setTiandituTokenFeedback({
                kind: "error",
                message: t("settings.network.missingBaseline"),
              });
            }
            return;
          }

          const payload: NetworkSettingsInput = {
            proxy_enabled: fresh.proxy_enabled,
            proxy_url: fresh.proxy_url,
            cache_enabled: fresh.cache_enabled,
            cache_dir: fresh.cache_dir,
            cache_limit_mb: fresh.cache_limit_mb,
            tianditu_token: nextToken,
            asf_ssl_verify: fresh.asf_ssl_verify,
            ...(fresh.global_mode ? { global_mode: fresh.global_mode } : {}),
            ...(fresh.source_overrides ? { source_overrides: fresh.source_overrides } : {}),
          };
          const saved = await saveNetworkSettings(payload);
          if (!saved.ok) {
            if (accountsMountedRef.current) {
              setTiandituTokenFeedback({
                kind: "error",
                message: t("settings.network.saveFailed", { error: saved.error }),
              });
            }
            return;
          }
          const _mergedSaved: NetworkSettings = {
            ...(saved && typeof saved === "object" ? saved : { ok: true }),
            ...payload,
          };
          void _mergedSaved;
          const draftUnchangedDuringSave = tiandituDraftRevisionRef.current === submitRevision;
          if (draftUnchangedDuringSave) {
            tiandituDraftDirtyRef.current = false;
          }
          if (resolveAccountsCacheScope() === scopeAtSubmit) {
            ensureScopedMonitoringMeta().tiandituStaticHydrated = true;
          }
          updateAccountsSettingsCache({ savedTiandituToken: nextToken }, scopeAtSubmit);
          if (typeof window !== "undefined") {
            const EventCtor =
              typeof window.CustomEvent === "function" ? window.CustomEvent : CustomEvent;
            window.dispatchEvent(
              new EventCtor(TIANDITU_TOKEN_UPDATED_EVENT, { detail: { token: nextToken } }),
            );
            dispatchCredentialsChangedEvent("tianditu");
          }
          if (accountsMountedRef.current) {
            setSavedTiandituToken(nextToken);
            if (draftUnchangedDuringSave) {
              setTiandituTokenDraft(nextToken);
            }
            setTiandituTokenFeedback({
              kind: "success",
              message: isClearing ? t("settings.network.tiandituCleared") : t("settings.network.tiandituSaved"),
            });
          }
        } catch (err: any) {
          if (accountsMountedRef.current) {
            setTiandituTokenFeedback({
              kind: "error",
              message: t("settings.network.saveFailed", { error: err?.message || t("settings.channels.backendError") }),
            });
          }
        } finally {
          pendingTiandituSavesRef.current = Math.max(0, pendingTiandituSavesRef.current - 1);
          if (resolveAccountsCacheScope() === scopeAtSubmit) {
            const scopedMeta = ensureScopedMonitoringMeta();
            scopedMeta.pendingTiandituSaves = Math.max(0, scopedMeta.pendingTiandituSaves - 1);
          }
          if (accountsMountedRef.current && pendingTiandituSavesRef.current === 0) {
            setSavingTiandituToken(false);
          }
        }
      });
    },
    [t],
  );

  const loadGeeQuota = useCallback(async (forceRefresh = false, manualToast = false) => {
    const scopeAtStart = resolveAccountsCacheScope();
    const requestEpoch = ensureScopedMonitoringMeta().geeMutationEpoch;
    if (forceRefresh) {
      setGeeRefreshingQuota(true);
    }
    try {
      const qs = await geeQuotaStatus(forceRefresh);
      if (
        resolveAccountsCacheScope() === scopeAtStart &&
        ensureScopedMonitoringMeta().geeMutationEpoch === requestEpoch &&
        isValidGeeQuotaSnapshot(qs)
      ) {
        updateAccountsSettingsCache({ geeQuota: qs }, scopeAtStart);
        if (accountsMountedRef.current) {
          setGeeQuota(qs);
        }
        if (manualToast) {
          emitTopToast({ text: t("accounts.gee.quotaRefreshedToast"), tone: "success" });
        }
      }
    } catch {
      // ignore in browser fixture mode
      if (manualToast) {
        emitTopToast({ text: t("accounts.gee.quotaRefreshFailedToast"), tone: "danger" });
      }
    } finally {
      if (forceRefresh && accountsMountedRef.current) {
        setGeeRefreshingQuota(false);
      }
    }
  }, [t]);

  const syncMountedStatusesFromScopedCache = useCallback((expectedScope: unknown) => {
    if (!accountsMountedRef.current || resolveAccountsCacheScope() !== expectedScope) return;
    const snap = getAccountsSettingsTabCacheSnapshot();
    setWired(snap.wired);
    setStatuses(snap.statuses);
    setPassiveAuthFailed(snap.passiveAuthFailed);
  }, []);

  const syncMountedGeeFromScopedCache = useCallback((expectedScope: unknown) => {
    if (!accountsMountedRef.current || resolveAccountsCacheScope() !== expectedScope) return;
    const snap = getAccountsSettingsTabCacheSnapshot();
    setPassiveAuthFailed(snap.passiveAuthFailed);
    setGeeConfigured(snap.geeConfigured);
    if (!geeSecretDirtyRef.current) {
      setGeeSecretMasked((prev) => (snap.geeConfigured ? true : prev));
    }
    if (!geeProjectDirtyRef.current && (snap.geeProjectId || !snap.geeConfigured)) {
      setGeeProjectId(snap.geeProjectId);
    }
    if (!geeAuthModeDirtyRef.current) {
      setGeeAuthMode(snap.geeAuthMode);
    }
    setGeeClientEmail(snap.geeClientEmail);
    setGeeQuota(snap.geeConfigured ? snap.geeQuota : null);
  }, []);

  const loadGeeStatus = useCallback(async (force = true) => {
    const scopeAtStart = resolveAccountsCacheScope();
    await fetchScopedGeeStatus(scopeAtStart, force);
    syncMountedGeeFromScopedCache(scopeAtStart);
  }, [syncMountedGeeFromScopedCache]);

  const loadStatuses = useCallback(async (force = true) => {
    const scopeAtStart = resolveAccountsCacheScope();
    await fetchScopedAccountStatuses(scopeAtStart, force);
    syncMountedStatusesFromScopedCache(scopeAtStart);
  }, [syncMountedStatusesFromScopedCache]);

  const otgAutoSave = useAutoSaveDraft({
    draftKey: otgKey,
    complete: Boolean(otgKey.trim()),
    save: async () => {
      const credentials = getDesktopShellBridge().credentials;
      return credentials ? credentials.saveOpentopographyKey(otgKey.trim()) : { ok: false, error: t("settings.accounts.credentialUnsupported") };
    },
    onSaved: async () => {
      if (accountsMountedRef.current) {
        setOtgDraftVisible(false);
        setOtgError(null);
      }
      await loadStatuses(true);
      dispatchCredentialsChangedEvent("opentopography");
    },
  });
  const gacosAutoSave = useAutoSaveDraft({
    draftKey: gacosEmail,
    complete: gacosDirty && isValidGacosEmail(gacosEmail),
    save: async () => {
      const credentials = getDesktopShellBridge().credentials;
      return credentials ? credentials.saveGacosEmail(gacosEmail.trim()) : { ok: false, error: t("settings.accounts.credentialUnsupported") };
    },
    onSaved: async () => {
      if (accountsMountedRef.current) {
        setGacosDirty(false);
        setGacosError(null);
      }
      ensureScopedMonitoringMeta().gacosStaticHydrated = true;
      updateAccountsSettingsCache({ gacosEmail: gacosEmail.trim() });
      await loadStatuses(true);
      dispatchCredentialsChangedEvent("gacos");
    },
  });

  async function saveOtgExplicit() {
    setOtgError(null);
    if (!otgKey.trim()) return;
    await otgAutoSave.saveNow(true);
  }

  async function saveGacosExplicit() {
    setGacosError(null);
    const trimmed = gacosEmail.trim();
    if (!trimmed) return;
    if (!isValidGacosEmail(trimmed)) {
      setGacosError(t("settings.accounts.invalidEmailFormat"));
      return;
    }
    setGacosDirty(true);
    await gacosAutoSave.saveNow(true);
  }

  useEffect(() => {
    const scopeAtMount = resolveAccountsCacheScope();
    // Session / OAuth accounts refresh silently only when uncached, TTL-expired, or 401-invalidated.
    // Tab switches within TTL execute zero RPCs and never probe Bhoonidhi.
    void loadStatuses(false);
    void loadGeeStatus(false);
    const onChanged = (event: Event) => {
      const changedAccountId = extractCredentialsChangedAccountId(event);
      if (changedAccountId) {
        setPassiveAuthFailed((prev) => {
          if (!prev[changedAccountId]) return prev;
          const next = { ...prev };
          delete next[changedAccountId];
          return next;
        });
      } else {
        setPassiveAuthFailed({});
      }
      if (!changedAccountId || (changedAccountId !== "gee" && changedAccountId !== "tianditu")) {
        void loadStatuses(true);
      }
      if (!changedAccountId || changedAccountId === "gee") {
        void loadGeeStatus(true);
      }
    };
    const onPassiveAuth = (event: Event) => {
      if (!accountsMountedRef.current || resolveAccountsCacheScope() !== scopeAtMount) return;
      const detail = (event as CustomEvent<{
        accountId?: AccountMonitoringPlatformId | null;
        tier?: AccountMonitoringTier;
        outcome?: "auth_failed" | "auth_ok";
      }>).detail;
      setPassiveAuthFailed(getAccountsSettingsTabCacheSnapshot().passiveAuthFailed);
      if (detail?.outcome === "auth_ok") return;
      // Strict rate-limited (Bhoonidhi) & static local never trigger active refresh on passive events.
      if (detail?.tier === "strict_rate_limited" || detail?.tier === "static_local") {
        return;
      }
      if (!detail?.accountId || detail.accountId !== "gee") {
        void loadStatuses(true);
      }
      if (!detail?.accountId || detail.accountId === "gee") {
        void loadGeeStatus(true);
      }
    };
    window.addEventListener("eostage:credentials-changed", onChanged);
    window.addEventListener(ACCOUNT_AUTH_INVALIDATED_EVENT, onPassiveAuth);
    return () => {
      window.removeEventListener("eostage:credentials-changed", onChanged);
      window.removeEventListener(ACCOUNT_AUTH_INVALIDATED_EVENT, onPassiveAuth);
    };
  }, [loadStatuses, loadGeeStatus]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const focusTargetFromHashOrEvent = (targetId?: string) => {
      const hash = window.location.hash;
      let pendingStorageId = "";
      try {
        pendingStorageId = window.sessionStorage?.getItem("eostage:pending-focus-account") || "";
        if (pendingStorageId) {
          window.sessionStorage?.removeItem("eostage:pending-focus-account");
        }
      } catch {
        // ignore storage access errors
      }
      const resolved =
        targetId ||
        pendingStorageId ||
        (["tianditu", "gee", "opentopography", "gacos", "cdse", "earthdata", "bhoonidhi", "usgs_m2m"].find(
          (id) => hash.includes(`scroll=${id}`) || hash.includes(`expand=${id}`),
        ) ?? "");
      if (!resolved) return;
      if (resolved === "gee") {
        setGeeExpanded(true);
      } else if (resolved === "tianditu") {
        setTiandituExpanded(true);
      } else {
        setExpandedAccountIds((prev) => {
          const next = new Set(prev);
          next.add(resolved as AccountId);
          return next;
        });
      }
      setTimeout(() => {
        document.getElementById(`account-card-${resolved}`)?.scrollIntoView({ behavior: "instant" as ScrollBehavior, block: "center" });
      }, 150);
    };
    focusTargetFromHashOrEvent();
    const onFocusCard = (ev: Event) => {
      const detail = (ev as CustomEvent<{ accountId?: string }>).detail;
      if (typeof window !== "undefined") {
        try {
          if (window.sessionStorage?.getItem("eostage:companion-credential-notice") === "1") {
            window.sessionStorage?.removeItem("eostage:companion-credential-notice");
            setCompanionNoticeVisible(true);
          } else if (!companionSetupNotice) {
            setCompanionNoticeVisible(false);
          }
        } catch {
          // ignore storage errors
        }
      }
      if (detail?.accountId) focusTargetFromHashOrEvent(detail.accountId);
    };
    const onHashChange = () => focusTargetFromHashOrEvent();
    window.addEventListener("hashchange", onHashChange);
    window.addEventListener("eostage:focus-account-card", onFocusCard);
    return () => {
      window.removeEventListener("hashchange", onHashChange);
      window.removeEventListener("eostage:focus-account-card", onFocusCard);
    };
  }, []);

  const gacosStatus = statuses.gacos;
  const gacosState: AccountState = gacosStatus?.state || "credentials_missing";

  // 回显已保存的 GACOS 通知邮箱（静态本地凭据：同生命周期内仅首次预热/变更时读取，切页不重复请求）
  useEffect(() => {
    let cancelled = false;
    const scopeAtMount = resolveAccountsCacheScope();
    const meta = ensureScopedMonitoringMeta();
    if (gacosState !== "credentials_missing" && !gacosEmail && !meta.gacosStaticHydrated) {
      void getDesktopShellBridge().credentials?.readForEdit("gacos_email").then((res) => {
        if (cancelled || resolveAccountsCacheScope() !== scopeAtMount) return;
        ensureScopedMonitoringMeta().gacosStaticHydrated = true;
        if (res?.ok && res.value) {
          updateAccountsSettingsCache({ gacosEmail: res.value }, scopeAtMount);
          setGacosEmail(res.value);
        }
      });
    }
    return () => { cancelled = true; };
  }, [gacosState, gacosEmail]);

  async function clearOtg() {
    setOtgBusy(true);
    setOtgError(null);
    setOtgRevealed(null);
    setOtgDraftVisible(false);
    otgAutoSave.reset();
    try {
      const credentials = getDesktopShellBridge().credentials;
      if (!credentials) throw new Error(t("settings.accounts.credentialUnsupported"));
      const result = await credentials.clearOpentopographyKey();
      if (!result.ok) {
        setOtgError(formatBridgeErrorValue(result));
        return;
      }
      setOtgKey("");
      await loadStatuses();
      dispatchCredentialsChangedEvent("opentopography");
    } catch (error) {
      setOtgError(formatBridgeErrorValue(error));
    } finally {
      setOtgBusy(false);
    }
  }

  async function toggleOtgReveal() {
    if (otgKey) {
      setOtgDraftVisible((prev) => !prev);
      return;
    }
    if (otgRevealed !== null) {
      setOtgRevealed(null);
      return;
    }
    setOtgRevealing(true);
    setOtgError(null);
    try {
      const credentials = getDesktopShellBridge().credentials;
      if (!credentials) return;
      const res = await credentials.reveal("opentopography_key");
      if (res?.ok && res.value !== null) {
        setOtgRevealed(res.value);
      } else {
        setOtgError(t("accounts.fields.readFailed"));
      }
    } catch {
      setOtgError(t("accounts.fields.readFailed"));
    } finally {
      setOtgRevealing(false);
    }
  }

  async function toggleGeeSecretReveal() {
    if (!geeSecretMasked) {
      setGeeSecretMasked(true);
      return;
    }
    if (geeSecret.trim()) {
      setGeeSecretMasked(false);
      return;
    }
    setGeeSecretRevealing(true);
    setGeeFeedback(null);
    try {
      const res: any = await queryOpenGeodata({
        dataset: "gee_account_reveal",
        code: geeProjectId.trim(),
      });
      if (res && res.ok && typeof res.value === "string" && res.value.trim()) {
        setGeeSecret(res.value);
        setGeeSecretMasked(false);
      } else {
        setGeeFeedback({ ok: false, message: String(res?.error || t("accounts.fields.readFailed")) });
      }
    } catch (err) {
      setGeeFeedback({ ok: false, message: formatBridgeErrorValue(err) });
    } finally {
      setGeeSecretRevealing(false);
    }
  }

  async function clearGacos() {
    setGacosBusy(true);
    setGacosError(null);
    gacosAutoSave.reset();
    try {
      const credentials = getDesktopShellBridge().credentials;
      if (!credentials) throw new Error(t("settings.accounts.credentialUnsupported"));
      const result = await credentials.clearGacosEmail();
      if (!result.ok) {
        setGacosError(formatBridgeErrorValue(result));
        return;
      }
      ensureScopedMonitoringMeta().gacosStaticHydrated = true;
      updateAccountsSettingsCache({ gacosEmail: "" });
      setGacosDirty(false);
      setGacosEmail("");
      await loadStatuses(true);
      dispatchCredentialsChangedEvent("gacos");
    } catch (error) {
      setGacosError(formatBridgeErrorValue(error));
    } finally {
      setGacosBusy(false);
    }
  }

  const visibleMetas = orderAccountsForSettings(filterRenderedAccounts(ACCOUNT_METAS));
  const accountMetas = visibleMetas.filter((meta) => meta.canLogin);
  const anonymousMetas = visibleMetas.filter((meta) => !meta.canLogin);
  const panelMap: Partial<Record<AccountId, React.ReactNode>> = {
    cdse: cdsePanel,
    earthdata: earthdataPanel,
    bhoonidhi: bhoonidhiPanel,
    usgs_m2m: usgsPanel,
  };

  function renderStateBadge(state: AccountState) {
    const className = "inline-flex items-center gap-1 rounded-full px-2 py-1 text-xs";
    const stateKeys = {
      logged_in: "loggedIn",
      login_required: "loginRequired",
      credentials_missing: "credentialsMissing",
      service_unavailable: "serviceUnavailable",
      not_required: "notRequired",
    } as const;
    const label = t(`settings.accounts.states.${stateKeys[state]}`);
    switch (state) {
      case "logged_in":
      case "login_required":
        return <span className={`${className} bg-sp-success-bg text-sp-success-text`}><CheckCircle2 className="h-3 w-3" />{label}</span>;
      case "credentials_missing":
        return <span className="inline-flex items-center text-xs font-normal text-sp-text-muted">{label}</span>;
      case "service_unavailable":
        return <span className={`${className} bg-sp-danger-bg text-sp-danger-text`}><AlertCircle className="h-3 w-3" />{label}</span>;
      case "not_required":
        return <span className={`${className} bg-sp-surface-muted text-sp-text-secondary`}><Globe className="h-3 w-3" />{label}</span>;
      default:
        return null;
    }
  }

  function renderAccountCard(meta: AccountMeta) {
    const status = statuses[meta.id];
    const state: AccountState = meta.id === "mpc" ? "not_required" : status?.state || "credentials_missing";
    const isExpanded = expandedAccountIds.has(meta.id);
    const injectedPanel = panelMap[meta.id];
    const canExpand = Boolean(injectedPanel) || meta.id === "opentopography";

    const otgConfigured = state !== "credentials_missing";
    const isShowingOtgMask = otgConfigured && !otgKey && otgRevealed === null;
    const isOtgRevealed = otgRevealed !== null;
    const isOtgVisible = isOtgRevealed || (Boolean(otgKey) && otgDraftVisible);
    const otgDisplayValue = isOtgRevealed ? otgRevealed : otgKey;
    const canToggleOtgEye = otgConfigured || Boolean(otgKey);
    const coverage = PROVIDER_CHANNEL_COVERAGE[meta.id];

    const toggleAccountExpand = () => {
      if (!canExpand) return;
      setExpandedAccountIds((previous) => {
        const next = new Set(previous);
        if (next.has(meta.id)) next.delete(meta.id);
        else next.add(meta.id);
        return next;
      });
    };

    return (
      <div key={meta.id} id={`account-card-${meta.id}`} className="eo-settings-card-row">
        <div
          onClick={canExpand ? toggleAccountExpand : undefined}
          className={`flex items-center justify-between gap-4${
            canExpand ? " cursor-pointer" : ""
          }`}
        >
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <div className="flex min-w-0 items-center gap-2 flex-wrap">
              <span className="text-[13px] font-semibold text-sp-text">{meta.name_zh}</span>
              <AccountPortalLinkButton
                target={meta.id}
                onError={meta.id === "opentopography" ? setOtgError : undefined}
              />
              {renderStateBadge(state)}
              {Boolean(passiveAuthFailed[meta.id]) && state !== "credentials_missing" && (
                <span
                  data-testid={`account-passive-auth-warning-${meta.id}`}
                  className="inline-flex items-center gap-1 rounded-full bg-sp-warning-bg px-2 py-1 text-xs text-sp-warning-text"
                >
                  <AlertTriangle className="h-3 w-3" />
                  {t("settings.accounts.invalid")}
                </span>
              )}
            </div>
            {coverage && (
              <p className="text-xs text-sp-text-secondary [text-wrap:pretty] leading-relaxed">
                {t(`accounts.catalog.providerSummaries.${meta.id}` as MessageKey)}
              </p>
            )}
          </div>
          {canExpand && (
            <button
              type="button"
              onClick={(event) => {
                event.stopPropagation();
                toggleAccountExpand();
              }}
              className="eo-settings-btn-secondary cred-action-btn bg-sp-accent-fill shrink-0"
            >
              {isExpanded ? t("settings.accounts.collapse") : state === "credentials_missing" ? t("settings.accounts.configure") : t("settings.accounts.manage")}
              <ChevronDown
                className={`h-3 w-3 text-sp-text-muted transition-transform duration-fast ease-sp${
                  isExpanded ? " rotate-180" : ""
                }`}
              />
            </button>
          )}
        </div>
        {isExpanded && injectedPanel && <div className="mt-2 border-t border-sp-divider pt-3">{injectedPanel}</div>}
        {isExpanded && meta.id === "opentopography" && (
          <div className="mt-2 space-y-3 border-t border-sp-divider pt-3">
            <div>
              <div className="mb-1 flex items-center justify-between gap-2 text-[13px]">
                <div className="flex items-center gap-2 flex-wrap">
                  <label htmlFor="opentopography-key" className="inline-flex items-center gap-2 text-[13px] text-sp-text-secondary">
                    <span className="whitespace-nowrap">{t("settings.accounts.apiKeyLabel")}</span>
                  </label>
                </div>
              </div>
              <div className="relative">
                <input
                  id="opentopography-key"
                  aria-label={t("settings.accounts.otgApiKeyAria")}
                  type={isOtgVisible ? "text" : "password"}
                  value={otgDisplayValue}
                  placeholder={isShowingOtgMask ? "••••••••" : t("accounts.catalog.otgPlaceholder")}
                  onChange={(event) => {
                    if (otgRevealed !== null) setOtgRevealed(null);
                    if (otgError) setOtgError(null);
                    setOtgKey(event.currentTarget.value);
                  }}
                  onBlur={() => void otgAutoSave.saveNow()}
                  disabled={otgBusy || otgRevealing}
                  readOnly={isOtgRevealed}
                  autoComplete="off"
                  className={`eo-settings-input w-full font-mono text-[13px] placeholder:font-sans disabled:opacity-50 ${
                    canToggleOtgEye ? "pr-9" : ""
                  }`}
                />
                {canToggleOtgEye && (
                  <button
                    type="button"
                    aria-label={isOtgVisible ? t("accounts.fields.hide") : t("accounts.fields.show")}
                    title={isOtgVisible ? t("accounts.fields.hide") : t("accounts.fields.show")}
                    disabled={otgBusy || otgRevealing}
                    onClick={() => void toggleOtgReveal()}
                    className="absolute right-1 top-1/2 -translate-y-1/2 rounded-sp-sm p-1 text-[13px] text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text focus:outline-none disabled:opacity-40"
                  >
                    {showOtgRevealSpinner ? (
                      <Loader2 className="h-4 w-4 animate-spin" />
                    ) : isOtgVisible ? (
                      <EyeOff className="h-4 w-4 text-sp-accent-strong" />
                    ) : (
                      <Eye className="h-4 w-4" />
                    )}
                  </button>
                )}
              </div>
            </div>
            <div className="flex min-h-[2rem] min-w-0 items-center gap-2">
              <button
                type="button"
                data-testid="opentopography-save-btn"
                aria-busy={otgAutoSave.state.status === "saving"}
                onClick={() => void saveOtgExplicit()}
                disabled={otgBusy || otgRevealing || otgAutoSave.state.status === "saving" || !otgKey.trim()}
                className="eo-settings-btn-primary h-8 shrink-0 whitespace-nowrap disabled:opacity-50"
              >
                {otgAutoSave.state.status === "saving" && <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" />}
                <span>{t("settings.accounts.save")}</span>
              </button>
              <button
                type="button"
                data-testid="opentopography-clear-btn"
                aria-busy={otgBusy}
                onClick={() => void clearOtg()}
                disabled={otgBusy || otgAutoSave.state.status === "saving" || state === "credentials_missing"}
                className="inline-flex h-8 min-w-[76px] shrink-0 items-center justify-center gap-1 whitespace-nowrap rounded-sp-sm border border-sp-line bg-sp-surface px-3 text-[13px] font-normal text-sp-danger-text transition-colors hover:bg-sp-danger-bg disabled:cursor-not-allowed disabled:opacity-40 disabled:text-sp-text-muted disabled:hover:bg-sp-surface cursor-pointer"
              >
                {showOtgClearSpinner ? <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" /> : <Trash2 className="h-3.5 w-3.5 shrink-0" />}
                {t("settings.accounts.clear")}
              </button>
              <div data-testid="opentopography-inline-feedback" className="flex min-w-0 flex-1 items-center">
                {(otgError ?? otgAutoSave.state.error) ? (
                  <p role="alert" title={otgError ?? otgAutoSave.state.error ?? undefined} className="min-w-0 truncate text-xs text-sp-danger-text">
                    {otgError ?? otgAutoSave.state.error}
                  </p>
                ) : otgAutoSave.state.status === "saving" ? (
                  <span role="status" className="min-w-0 truncate text-xs text-sp-text-muted">{t("settings.accounts.savingProgress")}</span>
                ) : otgAutoSave.savedNoticeVisible ? (
                  <span role="status" className="min-w-0 truncate text-xs text-sp-text-muted">{t("settings.accounts.saved")}</span>
                ) : null}
              </div>
            </div>
          </div>
        )}
      </div>
    );
  }

  const isGacosExpanded = expandedAccountIds.has("gacos" as AccountId);
  type GacosInContract = "gacos" extends AccountId ? true : false;
  const gacosEnabled: GacosInContract = true;
  const hasGeeSecretPresent = geeConfigured || Boolean(geeSecret.trim());
  const geeDisplaySecret = geeSecretMasked && hasGeeSecretPresent ? GEE_SECRET_MASK : geeSecret;

  return (
    <div className="eo-settings-layout">
      {/* EOStage SettingsPageHeader */}
      <div
        data-testid="settings-accounts-tour-anchor"
        className="eo-settings-page-header"
      >
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <div className="flex items-center gap-2 flex-wrap">
            <h2 className="text-[24px] font-bold text-sp-text tracking-[-0.02em] leading-tight">
              {t("settings.categories.auth")}
            </h2>
            {Boolean(import.meta.env?.DEV && isFixtureBackend()) && (
              <span className="inline-flex items-center gap-1 rounded-full border border-sp-line bg-sp-canvas px-3 py-1 text-xs text-sp-text-muted">
                <span className="h-1.5 w-1.5 rounded-full bg-sp-status-warning" />
                {t("settings.accounts.developmentFixture")}
              </span>
            )}
          </div>
        </div>
      </div>

      {!wired && <p role="status" className="text-xs text-sp-text-muted">{t("settings.accounts.statusUnavailable")}</p>}
      {(companionSetupNotice || companionNoticeVisible) && (
        <div
          role="note"
          data-testid="companion-credential-setup-notice"
          className="rounded-card border border-sp-accent/35 bg-sp-accent/10 p-3 text-xs text-sp-text flex items-start gap-2"
        >
          <AlertCircle className="h-4 w-4 text-sp-accent shrink-0" />
          <span className="leading-relaxed">
            {t("settings.accounts.companionSaveNoAutoDownloadNotice")}
          </span>
        </div>
      )}
      {/* Section 1: 需认证授权的数据源 */}
      <div className="eo-settings-section">
        <h3 className="text-[13px] font-semibold text-sp-text-secondary">{t("accounts.catalog.authSectionTitle")}</h3>

        <div className="eo-settings-card">
          <div className="eo-settings-card-content divide-y divide-sp-divider">
            {accountMetas.map(renderAccountCard)}
            {gacosEnabled && (
              <div id="account-card-gacos" className="eo-settings-card-row">
                <div
                  onClick={() =>
                    setExpandedAccountIds((previous) => {
                      const next = new Set(previous);
                      if (next.has("gacos" as AccountId)) next.delete("gacos" as AccountId);
                      else next.add("gacos" as AccountId);
                      return next;
                    })
                  }
                  className="flex items-center justify-between gap-4 cursor-pointer"
                >
                  <div className="flex min-w-0 flex-1 flex-col gap-1">
                    <div className="flex min-w-0 items-center gap-2 flex-wrap">
                      <span className="text-[13px] font-semibold text-sp-text">{t("settings.accounts.gacosTitle")}</span>
                      <AccountPortalLinkButton target="gacos" onError={setGacosError} />
                      {renderStateBadge(gacosState)}
                    </div>
                    <p className="text-xs text-sp-text-secondary [text-wrap:pretty] leading-relaxed">
                      {t("accounts.catalog.providerSummaries.gacos")}
                    </p>
                  </div>
                  <button
                    type="button"
                    onClick={(event) => {
                      event.stopPropagation();
                      setExpandedAccountIds((previous) => {
                        const next = new Set(previous);
                        if (next.has("gacos" as AccountId)) next.delete("gacos" as AccountId);
                        else next.add("gacos" as AccountId);
                        return next;
                      });
                    }}
                    className="eo-settings-btn-secondary cred-action-btn bg-sp-accent-fill shrink-0"
                  >
                    {isGacosExpanded
                      ? t("settings.accounts.collapse")
                      : gacosState === "credentials_missing"
                        ? t("settings.accounts.configure")
                        : t("settings.accounts.manage")}
                    <ChevronDown
                      className={`h-3 w-3 text-sp-text-muted transition-transform duration-fast ease-sp${
                        isGacosExpanded ? " rotate-180" : ""
                      }`}
                    />
                  </button>
                </div>
                {isGacosExpanded && (
                  <div className="mt-2 space-y-3 border-t border-sp-divider pt-3">
                    <div>
                      <label htmlFor="gacos-email" className="mb-1 inline-flex items-center gap-2 text-[13px] text-sp-text-secondary">
                        <span className="whitespace-nowrap">{t("settings.accounts.notificationEmail")}</span>
                      </label>
                      <input
                        id="gacos-email"
                        aria-label={t("settings.accounts.gacosNotificationEmail")}
                        type="email"
                        placeholder="name@institution.edu"
                        value={gacosEmail}
                        onChange={(event) => {
                          if (gacosError) setGacosError(null);
                          setGacosDirty(true);
                          setGacosEmail(event.currentTarget.value);
                        }}
                        onBlur={() => {
                          if (gacosDirty && isValidGacosEmail(gacosEmail)) {
                            void gacosAutoSave.saveNow();
                          }
                        }}
                        disabled={gacosBusy}
                        autoComplete="email"
                        className="eo-settings-input w-full font-sans text-[13px] disabled:opacity-50"
                      />
                    </div>
                    <div className="flex min-h-[2rem] min-w-0 items-center gap-2">
                      <button
                        type="button"
                        data-testid="gacos-save-btn"
                        aria-busy={gacosAutoSave.state.status === "saving"}
                        onClick={() => void saveGacosExplicit()}
                        disabled={gacosBusy || gacosAutoSave.state.status === "saving" || !gacosEmail.trim()}
                        className="eo-settings-btn-primary h-8 shrink-0 whitespace-nowrap disabled:opacity-50"
                      >
                        {gacosAutoSave.state.status === "saving" && <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" />}
                        <span>{t("settings.accounts.save")}</span>
                      </button>
                      <button
                        type="button"
                        data-testid="gacos-clear-btn"
                        aria-busy={gacosBusy}
                        onClick={() => void clearGacos()}
                        disabled={gacosBusy || gacosAutoSave.state.status === "saving" || gacosState === "credentials_missing"}
                        className="inline-flex h-8 min-w-[76px] shrink-0 items-center justify-center gap-1 whitespace-nowrap rounded-sp-sm border border-sp-line bg-sp-surface px-3 text-[13px] font-normal text-sp-danger-text transition-colors hover:bg-sp-danger-bg disabled:cursor-not-allowed disabled:opacity-40 disabled:text-sp-text-muted disabled:hover:bg-sp-surface cursor-pointer"
                      >
                        {showGacosClearSpinner ? <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" /> : <Trash2 className="h-3.5 w-3.5 shrink-0" />}
                        {t("settings.accounts.clear")}
                      </button>
                      <div data-testid="gacos-inline-feedback" className="flex min-w-0 flex-1 items-center">
                        {(gacosError ?? gacosAutoSave.state.error) ? (
                          <p role="alert" title={gacosError ?? gacosAutoSave.state.error ?? undefined} className="min-w-0 truncate text-xs text-sp-danger-text">
                            {gacosError ?? gacosAutoSave.state.error}
                          </p>
                        ) : gacosAutoSave.state.status === "saving" ? (
                          <span role="status" className="min-w-0 truncate text-xs text-sp-text-muted">{t("settings.accounts.savingProgress")}</span>
                        ) : gacosAutoSave.savedNoticeVisible ? (
                          <span role="status" className="min-w-0 truncate text-xs text-sp-text-muted">{t("settings.accounts.saved")}</span>
                        ) : null}
                      </div>
                    </div>
                  </div>
                )}
              </div>
            )}
            {/* Google Earth Engine (GEE) 账号与云项目配置 */}
            <div id="account-card-gee" className="eo-settings-card-row">
              <div
                onClick={() => setGeeExpanded((prev) => !prev)}
                className="flex items-center justify-between gap-4 cursor-pointer"
              >
                <div className="flex min-w-0 flex-1 flex-col gap-1">
                  <div className="flex min-w-0 items-center gap-2 flex-wrap">
                    <span className="text-[13px] font-semibold text-sp-text">
                      Google Earth Engine (GEE)
                    </span>
                    <AccountPortalLinkButton
                      target="gee"
                      onError={(message) => setGeeFeedback({ ok: false, message })}
                    />
                    {renderStateBadge(geeConfigured ? "logged_in" : "credentials_missing")}
                    {geeConfigured && geeQuota?.configured && (
                      <span
                        data-testid="gee-quota-tier-badge"
                        className="inline-flex items-center gap-1 rounded-full border border-sp-line bg-sp-surface-muted px-2 py-1 text-xs font-semibold text-sp-text"
                      >
                        {(() => {
                          const tierText = formatLocalizedGeeTierLabel(
                            geeQuota.account_tier,
                            geeQuota.account_tier_label,
                            locale
                          );
                          return geeQuota.monthly_limit_eecu_hours != null
                            ? t("accounts.gee.tierMonthlyBadge", {
                                tier: tierText,
                                hours: formatQuotaHours(geeQuota.monthly_limit_eecu_hours),
                              })
                            : tierText;
                        })()}
                      </span>
                    )}
                    {geeConfigured && geeQuota?.configured && geeQuota.parallelism_restricted && (
                      <span
                        data-testid="gee-quota-throttle-badge"
                        className="inline-flex items-center gap-1 rounded-full bg-sp-warning-bg px-2 py-1 text-xs font-semibold text-sp-warning-text"
                      >
                        <AlertTriangle className="h-3 w-3" />
                        <span>{t("accounts.gee.throttledBadge")}</span>
                      </span>
                    )}
                  </div>
                  <p className="text-xs text-sp-text-secondary [text-wrap:pretty] leading-relaxed">
                    {t("accounts.catalog.providerSummaries.gee")}
                  </p>
                </div>
                <button
                  type="button"
                  data-testid="gee-account-expand-btn"
                  onClick={(event) => {
                    event.stopPropagation();
                    setGeeExpanded((prev) => !prev);
                  }}
                  className="eo-settings-btn-secondary cred-action-btn bg-sp-accent-fill shrink-0"
                >
                  {geeExpanded
                    ? t("settings.accounts.collapse")
                    : geeConfigured
                      ? t("settings.accounts.manage")
                      : t("settings.accounts.configure")}
                  <ChevronDown
                    className={`h-3 w-3 text-sp-text-muted transition-transform duration-fast ease-sp${
                      geeExpanded ? " rotate-180" : ""
                    }`}
                  />
                </button>
              </div>

              {geeConfigured && geeQuota?.configured && (
                <div
                  data-testid="gee-quota-ledger-panel"
                  className="mt-3 rounded-sp-card border border-sp-line bg-sp-surface-muted p-3 flex flex-col gap-2"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-2 text-xs text-sp-text-secondary">
                      {geeQuota.read_requests_per_minute != null && (
                        <span>
                          {t("accounts.gee.readRatePerMinute", {
                            rpm: geeQuota.read_requests_per_minute,
                          })}
                        </span>
                      )}
                    </div>

                    <div className="flex flex-wrap items-center gap-1">
                      <button
                        type="button"
                        data-testid="gee-refresh-quota-btn"
                        aria-busy={geeRefreshingQuota}
                        disabled={geeRefreshingQuota}
                        onClick={() => void loadGeeQuota(true, true)}
                        className="inline-flex items-center gap-1 rounded-sp-sm bg-transparent px-2 py-1 text-[13px] text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover disabled:opacity-50 transition-colors cursor-pointer shrink-0"
                      >
                        <RefreshCw className={`h-3.5 w-3.5 shrink-0 ${geeQuotaSpinClass}`} />
                        <span>{t("accounts.gee.refreshQuotaBtn")}</span>
                      </button>
                      <button
                        type="button"
                        data-testid="gee-open-quota-config-btn"
                        onClick={() => openExternalUrlSafe(GEE_QUOTA_CONFIGURATION_URL)}
                        title={t("accounts.gee.quotaConfigTitle")}
                        className="inline-flex items-center gap-1 rounded-sp-sm bg-transparent px-2 py-1 text-[13px] text-sp-text-secondary hover:text-sp-text hover:bg-sp-hover transition-colors cursor-pointer"
                      >
                        <ExternalLink className="h-3 w-3" />
                        <span>{t("accounts.gee.quotaConfigBtn")}</span>
                      </button>
                    </div>
                  </div>

                  {geeQuota.cloud_monitoring.unlocked === true &&
                  geeQuota.cloud_monitoring.monthly_used_eecu_hours != null ? (
                    (() => {
                      const usedHoursNum = geeQuota.cloud_monitoring.monthly_used_eecu_hours;
                      const limitHoursNum = geeQuota.monthly_limit_eecu_hours;
                      if (limitHoursNum != null && limitHoursNum > 0) {
                        const remHoursNum =
                          geeQuota.cloud_monitoring.monthly_remaining_eecu_hours ??
                          Math.max(0, limitHoursNum - usedHoursNum);
                        const remPct = Math.max(0, Math.min(100, (remHoursNum / limitHoursNum) * 100));
                        const usedPct = Math.max(0, Math.min(100, (usedHoursNum / limitHoursNum) * 100));
                        const usedHours = formatQuotaHours(usedHoursNum);
                        const limitHours = formatQuotaHours(limitHoursNum);
                        const remainingHours = formatQuotaHours(remHoursNum);
                        const pct = formatQuotaHours(Number(remPct.toFixed(1)));
                        return (
                          <div
                            data-testid="gee-cloud-quota-unlocked"
                            className="rounded-sp-md border border-sp-line bg-sp-surface p-2 flex flex-col gap-2"
                          >
                            <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-sp-text">
                              <span>
                                {t("accounts.gee.unlockedRemainingSummary", {
                                  used: usedHours,
                                  limit: limitHours,
                                  remaining: remainingHours,
                                  pct,
                                })}
                              </span>
                            </div>
                            <div
                              role="progressbar"
                              data-testid="gee-cloud-quota-progressbar"
                              aria-label={t("accounts.gee.progressBarAria")}
                              aria-valuemin={0}
                              aria-valuemax={limitHoursNum}
                              aria-valuenow={usedHoursNum}
                              className="h-2 w-full overflow-hidden rounded-full bg-sp-surface-muted"
                            >
                              <div
                                data-testid="gee-cloud-quota-progress-fill"
                                style={{ width: `${usedPct}%` }}
                                className={`h-full rounded-full transition-all ${
                                  usedPct >= 85 ? "bg-sp-status-warning" : "bg-sp-accent"
                                }`}
                              />
                            </div>
                          </div>
                        );
                      }
                      return (
                        <div
                          data-testid="gee-cloud-quota-unlocked"
                          className="rounded-sp-md border border-sp-line bg-sp-surface p-2 text-xs text-sp-text"
                        >
                          {t("accounts.gee.commercialUsedSummary", {
                            used: formatQuotaHours(usedHoursNum),
                          })}
                        </div>
                      );
                    })()
                  ) : (
                    <div
                      data-testid="gee-cloud-quota-cardless-note"
                      className="rounded-sp-md border border-sp-line bg-sp-surface px-3 py-2 text-xs text-sp-text-secondary leading-snug"
                    >
                      {t("accounts.gee.cardlessSafeNote")}
                    </div>
                  )}

                  <div
                    data-testid="gee-local-usage-ledger"
                    className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-sp-divider text-xs text-sp-text-secondary"
                  >
                    <span>
                      {t("accounts.gee.localLedgerSummary", {
                        month: geeQuota.local_ledger.month_utc,
                        total: geeQuota.local_ledger.total_requests,
                        analysis: geeQuota.local_ledger.analysis_runs,
                        downloads: geeQuota.local_ledger.chunk_downloads,
                        scripts: geeQuota.local_ledger.script_runs,
                      })}
                    </span>
                    <span className="font-mono text-sp-text">
                      {geeQuota.local_ledger.has_eecu_profile &&
                      geeQuota.local_ledger.profiled_eecu_seconds > 0
                        ? t("accounts.gee.localLedgerProfiled", {
                            eecu: geeQuota.local_ledger.profiled_eecu_seconds.toFixed(2),
                            wall: geeQuota.local_ledger.total_wall_seconds.toFixed(1),
                          })
                        : t("accounts.gee.localLedgerWallOnly", {
                            wall: geeQuota.local_ledger.total_wall_seconds.toFixed(1),
                          })}
                    </span>
                  </div>
                </div>
              )}

              {geeExpanded && (
                <div className="mt-2 space-y-3 border-t border-sp-divider pt-3">
                  <div>
                    <div className="mb-1 flex items-center gap-2 flex-wrap text-[13px]">
                      <label htmlFor="gee-project-id" className="inline-flex items-center flex-wrap gap-2 text-[13px] text-sp-text-secondary">
                        <span>{t("accounts.gee.projectIdLabel")}</span>
                        {geeConfigured && geeClientEmail && (
                          <span className="font-mono text-xs text-sp-text-muted max-w-full truncate">
                            {geeClientEmail}
                          </span>
                        )}
                      </label>
                    </div>
                    <input
                      id="gee-project-id"
                      data-testid="gee-project-id"
                      aria-label={t("accounts.gee.projectIdLabel")}
                      type="text"
                      placeholder={t("accounts.gee.projectIdPlaceholder")}
                      value={geeProjectId}
                      onChange={(e) => {
                        geeProjectDirtyRef.current = true;
                        setGeeProjectId(e.currentTarget.value);
                      }}
                      disabled={geeBusy}
                      className="eo-settings-input w-full font-sans text-[13px] disabled:opacity-50"
                    />
                  </div>

                  <div>
                    <div className="mb-1 flex items-center justify-between gap-2 flex-wrap">
                      <div className="flex items-center gap-2">
                        <span className="text-[13px] text-sp-text-secondary">{t("accounts.gee.credentialTypeLabel")}</span>
                      </div>
                      <div className="inline-flex rounded-sp-sm bg-sp-surface-muted p-1">
                        <button
                          type="button"
                          data-testid="gee-auth-mode-sa"
                          onClick={() => {
                            geeAuthModeDirtyRef.current = true;
                            setGeeAuthMode("service_account");
                          }}
                          className={`rounded-sp-xs px-3 py-1 text-[13px] cursor-pointer ${
                            geeAuthMode === "service_account"
                              ? "bg-sp-surface text-sp-text font-semibold shadow-xs"
                              : "text-sp-text-secondary hover:text-sp-text"
                          }`}
                        >
                          {t("accounts.gee.modeServiceAccount")}
                        </button>
                        <button
                          type="button"
                          data-testid="gee-auth-mode-oauth"
                          onClick={() => {
                            geeAuthModeDirtyRef.current = true;
                            setGeeAuthMode("oauth_token");
                          }}
                          className={`rounded-sp-xs px-3 py-1 text-[13px] cursor-pointer ${
                            geeAuthMode === "oauth_token"
                              ? "bg-sp-surface text-sp-text font-semibold shadow-xs"
                              : "text-sp-text-secondary hover:text-sp-text"
                          }`}
                        >
                          {t("accounts.gee.modeOauthToken")}
                        </button>
                      </div>
                    </div>
                    <div className="relative">
                      <textarea
                        id="gee-secret-input"
                        data-testid="gee-secret-input"
                        aria-label={t("accounts.gee.secretInputAria")}
                        rows={3}
                        placeholder={
                          geeAuthMode === "service_account"
                            ? t("accounts.gee.saPlaceholder")
                            : t("accounts.gee.oauthPlaceholder")
                        }
                        value={geeDisplaySecret}
                        onChange={(e) => {
                          geeSecretDirtyRef.current = true;
                          const raw = e.currentTarget.value;
                          const nextSecret = geeSecretMasked ? raw.replaceAll("•", "") : raw;
                          if (geeSecretMasked) {
                            setGeeSecretMasked(false);
                          }
                          setGeeSecret(nextSecret);
                          if (!geeProjectId.trim() && nextSecret.trimStart().startsWith("{")) {
                            try {
                              const parsed = JSON.parse(nextSecret.trim());
                              const inferredPid =
                                (typeof parsed?.project_id === "string" && parsed.project_id.trim()) ||
                                (typeof parsed?.quota_project_id === "string" && parsed.quota_project_id.trim()) ||
                                "";
                              if (inferredPid) {
                                geeProjectDirtyRef.current = true;
                                setGeeProjectId(inferredPid);
                              }
                            } catch {
                              // Ignore partial JSON while typing
                            }
                          }
                        }}
                        disabled={geeBusy || geeSecretRevealing}
                        className={`eo-settings-input w-full py-2 font-mono text-[13px] placeholder:font-sans disabled:opacity-50 ${
                          hasGeeSecretPresent ? "pr-10" : ""
                        }`}
                      />
                      {hasGeeSecretPresent && (
                        <button
                          type="button"
                          data-testid="gee-secret-reveal-btn"
                          aria-label={geeSecretMasked ? t("accounts.fields.show") : t("accounts.fields.hide")}
                          title={geeSecretMasked ? t("accounts.fields.show") : t("accounts.fields.hide")}
                          disabled={geeBusy || geeSecretRevealing}
                          onClick={() => void toggleGeeSecretReveal()}
                          className="absolute right-2 top-2 rounded-sp-sm p-1 text-[13px] text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text focus:outline-none disabled:opacity-40 cursor-pointer"
                        >
                          {showGeeSecretSpinner ? (
                            <Loader2 className="h-4 w-4 animate-spin" />
                          ) : geeSecretMasked ? (
                            <Eye className="h-4 w-4" />
                          ) : (
                            <EyeOff className="h-4 w-4 text-sp-accent-strong" />
                          )}
                        </button>
                      )}
                    </div>
                  </div>

                  <div className="flex min-h-[2rem] min-w-0 items-center gap-2">
                    <div className="flex shrink-0 items-center gap-2">
                    <button
                      type="button"
                      data-testid="gee-account-save-btn"
                      aria-busy={geeAction === "save"}
                      disabled={geeBusy || !geeProjectId.trim() || (!geeSecret.trim() && !geeConfigured)}
                      onClick={async () => {
                        setGeeAction("save");
                        setGeeFeedback(null);
                        const secretToSave = geeSecretMasked ? geeSecret.trim() : geeSecret.trim();
                        try {
                          const res: any = await queryOpenGeodata({
                            dataset: "gee_account_save",
                            code: geeProjectId.trim(),
                            keyword: geeAuthMode,
                            sql: secretToSave,
                          });
                          if (res && res.ok) {
                            bumpScopedGeeMutationEpoch();
                            geeProjectDirtyRef.current = false;
                            geeAuthModeDirtyRef.current = false;
                            geeSecretDirtyRef.current = false;
                            updateAccountsSettingsCache({
                              geeConfigured: true,
                              geeSecretMasked: true,
                              geeProjectId: geeProjectId.trim(),
                              geeAuthMode,
                            });
                            setGeeConfigured(true);
                            setGeeSecretMasked(true);
                            setGeeFeedback({
                              ok: true,
                              message:
                                locale === "zh-CN"
                                  ? String(res.message || res.message_zh || t("accounts.gee.savedDefaultMsg"))
                                  : t("accounts.gee.savedDefaultMsg"),
                            });
                            dispatchCredentialsChangedEvent("gee");
                            void loadGeeQuota(true);
                          } else {
                            setGeeFeedback({
                              ok: false,
                              message: String(res?.error || t("accounts.gee.saveFailedDefaultMsg")),
                            });
                          }
                        } catch (err) {
                          setGeeFeedback({ ok: false, message: formatBridgeErrorValue(err) });
                        } finally {
                          setGeeAction(null);
                        }
                      }}
                      className="cred-action-btn inline-flex h-8 min-w-[96px] shrink-0 items-center justify-center gap-1 whitespace-nowrap px-3 text-[13px] cursor-pointer disabled:opacity-50"
                    >
                      {showGeeSaveSpinner ? <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" /> : null}
                      <span>{t("accounts.gee.saveCredentialsBtn")}</span>
                    </button>

                    <button
                      type="button"
                      data-testid="gee-account-verify-btn"
                      aria-busy={geeAction === "verify"}
                      disabled={geeBusy || (!geeConfigured && (!geeProjectId.trim() || !geeSecret.trim()))}
                      onClick={async () => {
                        setGeeAction("verify");
                        setGeeFeedback(null);
                        try {
                          const res: any = await queryOpenGeodata({
                            dataset: "gee_account_verify",
                            code: geeProjectId.trim(),
                            keyword: geeAuthMode,
                            sql: geeSecret.trim(),
                          });
                          if (res && res.ok) {
                            setGeeFeedback({
                              ok: true,
                              message:
                                locale === "zh-CN"
                                  ? String(res.message || res.message_zh || t("accounts.gee.verifiedDefaultMsg"))
                                  : t("accounts.gee.verifiedDefaultMsg"),
                            });
                            void loadGeeQuota(true);
                          } else {
                            setGeeFeedback({
                              ok: false,
                              message: String(res?.error || t("accounts.gee.verifyFailedDefaultMsg")),
                            });
                          }
                        } catch (err) {
                          setGeeFeedback({ ok: false, message: formatBridgeErrorValue(err) });
                        } finally {
                          setGeeAction(null);
                        }
                      }}
                      className="eo-settings-btn-secondary inline-flex h-8 min-w-[92px] shrink-0 items-center justify-center gap-1 whitespace-nowrap px-3 text-[13px] cursor-pointer disabled:opacity-50"
                    >
                      {showGeeVerifySpinner ? <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" /> : null}
                      <span>{t("accounts.gee.testConnectionBtn")}</span>
                    </button>

                    <button
                      type="button"
                      data-testid="gee-account-clear-btn"
                      aria-busy={geeAction === "clear"}
                      disabled={geeBusy || !geeConfigured}
                      onClick={async () => {
                        setGeeAction("clear");
                        setGeeFeedback(null);
                        try {
                          const res: any = await queryOpenGeodata({ dataset: "gee_account_clear" });
                          if (res && res.ok) {
                            bumpScopedGeeMutationEpoch();
                            geeProjectDirtyRef.current = false;
                            geeAuthModeDirtyRef.current = false;
                            geeSecretDirtyRef.current = false;
                            updateAccountsSettingsCache({
                              geeConfigured: false,
                              geeQuota: null,
                              geeProjectId: "",
                              geeSecretMasked: false,
                              geeClientEmail: null,
                            });
                            setGeeConfigured(false);
                            setGeeQuota(null);
                            setGeeProjectId("");
                            setGeeSecret("");
                            setGeeSecretMasked(false);
                            setGeeClientEmail(null);
                            setGeeFeedback({ ok: true, message: t("accounts.gee.clearedDefaultMsg") });
                            dispatchCredentialsChangedEvent("gee");
                          }
                        } catch (err) {
                          setGeeFeedback({ ok: false, message: formatBridgeErrorValue(err) });
                        } finally {
                          setGeeAction(null);
                        }
                      }}
                      className="inline-flex h-8 min-w-[80px] shrink-0 items-center justify-center gap-1 whitespace-nowrap rounded-sp-sm border border-sp-line bg-sp-surface px-3 text-[13px] font-normal text-sp-danger-text transition-colors hover:bg-sp-danger-bg disabled:cursor-not-allowed disabled:opacity-40 disabled:text-sp-text-muted disabled:hover:bg-sp-surface cursor-pointer"
                    >
                      {showGeeClearSpinner ? (
                        <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" />
                      ) : (
                        <Trash2 className="h-3.5 w-3.5 shrink-0" />
                      )}
                      <span>{t("settings.accounts.clear")}</span>
                    </button>
                    </div>
                    <div data-testid="gee-inline-feedback" className="flex min-w-0 flex-1 items-center">
                      {geeFeedback && (
                        <div
                          role={geeFeedback.ok ? "status" : "alert"}
                          data-testid="gee-feedback-msg"
                          title={geeFeedback.message}
                          className={`inline-flex min-w-0 max-w-full items-center gap-1 text-xs ${
                            geeFeedback.ok
                              ? "text-sp-success-text"
                              : "text-sp-danger-text"
                          }`}
                        >
                          {geeFeedback.ok ? (
                            <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-sp-success-text" />
                          ) : (
                            <AlertCircle className="h-3.5 w-3.5 shrink-0 text-sp-danger-text" />
                          )}
                          <span className="min-w-0 truncate">{geeFeedback.message}</span>
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              )}
            </div>

            {/* 天地图（Tianditu）个人 Token 配置 */}
            <div id="account-card-tianditu" className="eo-settings-card-row">
              <div
                onClick={() => setTiandituExpanded((prev) => !prev)}
                className="flex items-center justify-between gap-4 cursor-pointer"
              >
                <div className="flex min-w-0 flex-1 flex-col gap-1">
                  <div className="flex min-w-0 items-center gap-2 flex-wrap">
                    <span className="text-[13px] font-semibold text-sp-text">
                      {t("settings.accounts.tiandituTitle")}
                    </span>
                    <AccountPortalLinkButton
                      target="tianditu"
                      onError={(message) =>
                        setTiandituTokenFeedback({ kind: "error", message })
                      }
                    />
                    {renderStateBadge(savedTiandituToken.length > 0 ? "logged_in" : "credentials_missing")}
                  </div>
                  <p className="text-xs text-sp-text-secondary [text-wrap:pretty] leading-relaxed">
                    {t("settings.network.tiandituDescription")}
                  </p>
                </div>
                <button
                  type="button"
                  data-testid="tianditu-account-expand-btn"
                  onClick={(event) => {
                    event.stopPropagation();
                    setTiandituExpanded((prev) => !prev);
                  }}
                  className="eo-settings-btn-secondary cred-action-btn bg-sp-accent-fill shrink-0"
                >
                  {tiandituExpanded
                    ? t("settings.accounts.collapse")
                    : savedTiandituToken.length > 0
                      ? t("settings.accounts.manage")
                      : t("settings.accounts.configure")}
                  <ChevronDown
                    className={`h-3 w-3 text-sp-text-muted transition-transform duration-fast ease-sp${
                      tiandituExpanded ? " rotate-180" : ""
                    }`}
                  />
                </button>
              </div>

              {tiandituExpanded && (
                <div className="mt-2 space-y-3 border-t border-sp-divider pt-3">
                  {savedTiandituToken.length === 0 ? (
                    <div
                      data-testid="network-tianditu-shared-notice"
                      className="flex items-start gap-2 rounded-sp-sm border border-sp-line bg-sp-warning-bg p-3 text-xs leading-relaxed text-sp-warning-text"
                    >
                      <AlertTriangle className="mt-1 h-4 w-4 shrink-0" />
                      <span>{t("settings.network.tiandituSharedNotice")}</span>
                    </div>
                  ) : (
                    <div className="flex items-center gap-2 text-xs text-sp-success-text">
                      <CheckCircle2 className="h-3.5 w-3.5 shrink-0" />
                      <span>{t("settings.network.tiandituConfiguredStatus")}</span>
                    </div>
                  )}

                  <div className="relative min-w-0">
                    <KeyRound className="pointer-events-none absolute left-3 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-sp-text-muted" />
                    <input
                      id="network-tianditu-token"
                      data-testid="network-tianditu-token-input"
                      type={showTiandituToken ? "text" : "password"}
                      disabled={savingTiandituToken}
                      aria-label={t("settings.network.tiandituFieldLabel")}
                      placeholder={t("settings.network.tiandituPlaceholder")}
                      value={tiandituTokenDraft}
                      onChange={(e) => {
                        tiandituDraftDirtyRef.current = true;
                        tiandituDraftRevisionRef.current += 1;
                        setTiandituTokenDraft(e.target.value);
                        if (tiandituTokenFeedback) setTiandituTokenFeedback(null);
                      }}
                      className="eo-settings-input w-full pl-8 pr-16 font-mono text-[13px] placeholder:font-sans"
                    />
                    <button
                      type="button"
                      onClick={() => setShowTiandituToken((prev) => !prev)}
                      aria-label={
                        showTiandituToken
                          ? t("settings.network.tiandituHideBtn")
                          : t("settings.network.tiandituShowBtn")
                      }
                      className="absolute right-2 top-1/2 inline-flex -translate-y-1/2 items-center gap-1 px-2 py-1 text-[13px] text-sp-text-secondary hover:text-sp-text cursor-pointer"
                    >
                      {showTiandituToken ? (
                        <EyeOff className="h-3.5 w-3.5" />
                      ) : (
                        <Eye className="h-3.5 w-3.5" />
                      )}
                    </button>
                  </div>

                  <div className="flex min-h-[2rem] min-w-0 items-center gap-2">
                    <div className="flex shrink-0 items-center gap-2">
                      <button
                        type="button"
                        data-testid="network-tianditu-save-btn"
                        disabled={savingTiandituToken}
                        onClick={() => void persistTiandituToken(tiandituTokenDraft, false)}
                        className="eo-settings-btn-primary h-8 shrink-0 whitespace-nowrap disabled:opacity-50"
                      >
                        {showTiandituSaveSpinner && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                        <span>{t("settings.network.tiandituSaveBtn")}</span>
                      </button>

                      {savedTiandituToken.length > 0 && (
                        <button
                          type="button"
                          data-testid="network-tianditu-clear-btn"
                          disabled={savingTiandituToken}
                          onClick={() => void persistTiandituToken("", true)}
                          className="eo-settings-btn-secondary h-8 shrink-0 whitespace-nowrap disabled:opacity-50"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                          <span>{t("settings.network.tiandituClearBtn")}</span>
                        </button>
                      )}
                    </div>

                    <div data-testid="tianditu-inline-feedback" className="flex min-w-0 flex-1 items-center">
                      {tiandituTokenFeedback && (
                        <span
                          role={tiandituTokenFeedback.kind === "error" ? "alert" : "status"}
                          data-testid="network-tianditu-feedback"
                          title={tiandituTokenFeedback.message}
                          className={`inline-flex min-w-0 max-w-full items-center gap-1 text-xs ${
                            tiandituTokenFeedback.kind === "error"
                              ? "text-sp-danger-text"
                              : "text-sp-success-text"
                          }`}
                        >
                          {tiandituTokenFeedback.kind === "error" ? (
                            <AlertCircle className="h-3.5 w-3.5 shrink-0" />
                          ) : (
                            <CheckCircle2 className="h-3.5 w-3.5 shrink-0" />
                          )}
                          <span className="min-w-0 truncate">{tiandituTokenFeedback.message}</span>
                        </span>
                      )}
                    </div>
                  </div>
                </div>
              )}
            </div>
          </div>
          <div className="eo-settings-card-beard">
            <span>{t("accounts.gee.localVaultFooterNote")}</span>
          </div>
        </div>

        <ClmsEgmsCredentialCard id="clms-egms-settings-card" className="mt-3" />
        <CdsApiKeyCredentialCard id="cds-api-settings-card" className="mt-3" />
      </div>

      {/* Section 2: 免登录开放数据源（统一展示 MPC 与 13 个国际开放科学公共直连渠道，并附官网链接） */}
      {(anonymousMetas.length > 0 || OPEN_DIRECT_EXTRA_SOURCES.length > 0) && (
        <div className="eo-settings-section">
          <div className="flex items-center justify-between gap-2 flex-wrap">
            <h3 className="text-[13px] font-semibold text-sp-text-secondary">
              {t("accounts.catalog.openSectionTitle")}
            </h3>
          </div>
          <div className="eo-settings-card">
            <div className="eo-settings-card-content">
              <div data-testid="open-direct-channels-summary" className="eo-settings-card-row eo-settings-card-row-static">
                <div className="sp-grid-cards-sm">
                  {anonymousMetas.map((meta) => (
                    <div
                      key={meta.id}
                      id={`account-card-${meta.id}`}
                      data-testid={`open-channel-card-${meta.id}`}
                      className="flex flex-col gap-1 rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2"
                    >
                      <div className="flex items-start justify-between gap-2">
                        <span className="text-[13px] font-semibold text-sp-text min-w-0 leading-snug">
                          {meta.name_zh}
                        </span>
                        <AccountPortalLinkButton target={meta.id} className="-mt-1 -mr-1" />
                      </div>
                      <span className="text-xs text-sp-text-secondary [text-wrap:pretty] leading-relaxed">
                        {t(`accounts.catalog.providerSummaries.${meta.id}` as MessageKey)}
                      </span>
                    </div>
                  ))}
                  {OPEN_DIRECT_EXTRA_SOURCES.map((src) => {
                    const sourceName = t(`accounts.catalog.openExtra.${src.id}_name` as MessageKey);
                    const portalTitle = t("accounts.catalog.openPortalTitle", { name: sourceName });
                    return (
                      <div
                        key={src.id}
                        data-testid={`open-channel-card-${src.id}`}
                        className="flex flex-col gap-1 rounded-sp-sm border border-sp-line bg-sp-canvas px-3 py-2"
                      >
                        <div className="flex items-start justify-between gap-2">
                          <span className="text-[13px] font-semibold text-sp-text min-w-0 leading-snug">
                            {sourceName}
                          </span>
                          <a
                            href={src.url}
                            target="_blank"
                            rel="noopener noreferrer"
                            data-testid={`open-channel-link-${src.id}`}
                            aria-label={portalTitle}
                            title={`${portalTitle} (${src.url})`}
                            onClick={(event) => {
                              event.preventDefault();
                              openExternalUrlSafe(src.url);
                            }}
                            className="-mt-1 -mr-1 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm bg-transparent text-[13px] text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent cursor-pointer"
                          >
                            <ArrowUpRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                          </a>
                        </div>
                        <span className="text-xs text-sp-text-secondary [text-wrap:pretty] leading-relaxed">
                          {t(`accounts.catalog.openExtra.${src.id}_detail` as MessageKey)}
                        </span>
                      </div>
                    );
                  })}
                </div>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
