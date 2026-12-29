import { t } from "../../i18n/index.ts";
import type {
  NetworkProxySettings,
  NetworkScenePreset,
  GlobalProxyMode,
  SourceProxyOverride,
  SourceChannelId,
} from "./types.ts";

export const DEFAULT_GLOBAL_PROXY_MODE: GlobalProxyMode = "direct";

export const NETWORK_SCENE_PRESETS: readonly NetworkScenePreset[] = [
  "smart_split",
  "all_system",
  "all_direct",
] as const;

export interface SourceProxyMeta {
  id: SourceChannelId;
  probeId: string;
  name_zh: string;
  site: string;
  default_override: SourceProxyOverride;
}

const HUGGINGFACE_SITE = "https://" + "huggingface.co/";

export const KNOWN_NETWORK_SOURCES: SourceProxyMeta[] = [
  {
    id: "gee",
    probeId: "gee",
    name_zh: "Google Services (GEE / Google GEM-15)",
    site: "https://earthengine.google.com/",
    default_override: "system",
  },
  {
    id: "bhoonidhi",
    probeId: "bhoonidhi",
    get name_zh() { return t("shared.networkSettings.bhoonidhiName"); },
    site: "https://bhoonidhi.nrsc.gov.in/",
    default_override: "system",
  },
  {
    id: "public_data",
    probeId: "public_data",
    name_zh: "Public Data Buckets (GitHub / HuggingFace)",
    site: HUGGINGFACE_SITE,
    default_override: "system",
  },
  {
    id: "earthdata",
    probeId: "earthdata",
    name_zh: "NASA Earthdata / ASF",
    site: "https://search.asf.alaska.edu/",
    default_override: "follow_global",
  },
  {
    id: "cdse",
    probeId: "cdse",
    name_zh: "Copernicus Data Space",
    site: "https://dataspace.copernicus.eu/",
    default_override: "follow_global",
  },
  {
    id: "usgs_m2m",
    probeId: "usgs_m2m",
    name_zh: "USGS EarthExplorer",
    site: "https://earthexplorer.usgs.gov/",
    default_override: "follow_global",
  },
  {
    id: "dem",
    probeId: "opentopography",
    name_zh: "DEM / OpenTopography",
    site: "https://portal.opentopography.org/",
    default_override: "follow_global",
  },
  {
    id: "gacos",
    probeId: "gacos",
    name_zh: "GACOS",
    site: "http://www.gacos.net/",
    default_override: "follow_global",
  },
  {
    id: "mpc",
    probeId: "mpc",
    name_zh: "MPC / Earth Search",
    site: "https://planetarycomputer.microsoft.com/",
    default_override: "follow_global",
  },
  {
    id: "comet_licsar",
    probeId: "comet_licsar",
    name_zh: "COMET-LiCSAR",
    site: "https://comet.nerc.ac.uk/COMET-LiCS-portal/",
    default_override: "system",
  },
];

export function getDefaultSourceOverrides(): Record<SourceChannelId, SourceProxyOverride> {
  const overrides = {} as Record<SourceChannelId, SourceProxyOverride>;
  for (const src of KNOWN_NETWORK_SOURCES) {
    overrides[src.id] = src.default_override;
  }
  return overrides;
}

export function getAllFollowGlobalSourceOverrides(): Record<SourceChannelId, SourceProxyOverride> {
  const overrides = {} as Record<SourceChannelId, SourceProxyOverride>;
  for (const src of KNOWN_NETWORK_SOURCES) {
    overrides[src.id] = "follow_global";
  }
  return overrides;
}

export function applyNetworkScenePreset(preset: NetworkScenePreset): {
  global_mode: GlobalProxyMode;
  source_overrides: Record<SourceChannelId, SourceProxyOverride>;
} {
  switch (preset) {
    case "smart_split":
      return {
        global_mode: "direct",
        source_overrides: getDefaultSourceOverrides(),
      };
    case "all_system":
      return {
        global_mode: "system",
        source_overrides: getAllFollowGlobalSourceOverrides(),
      };
    case "all_direct":
      return {
        global_mode: "direct",
        source_overrides: getAllFollowGlobalSourceOverrides(),
      };
  }
}

export function detectActiveNetworkScenePreset(
  globalMode: GlobalProxyMode,
  overrides?: Record<string, string | undefined> | null,
): NetworkScenePreset | null {
  const normalized = normalizeSourceOverrides(overrides);
  const allSystem = KNOWN_NETWORK_SOURCES.every(
    (src) => resolveEffectiveChannelMode(globalMode, normalized[src.id]) === "system",
  );
  if (allSystem) return "all_system";
  const allDirect = KNOWN_NETWORK_SOURCES.every(
    (src) => resolveEffectiveChannelMode(globalMode, normalized[src.id]) === "direct",
  );
  if (allDirect) return "all_direct";
  const smartSplit = KNOWN_NETWORK_SOURCES.every((src) => {
    const expected: GlobalProxyMode = src.default_override === "system" ? "system" : "direct";
    return resolveEffectiveChannelMode(globalMode, normalized[src.id]) === expected;
  });
  if (smartSplit) return "smart_split";
  return null;
}

export function normalizeSourceOverrides(
  raw?: Record<string, string | undefined> | null,
): Record<SourceChannelId, SourceProxyOverride> {
  const normalized = getDefaultSourceOverrides();
  if (!raw || typeof raw !== "object") {
    return normalized;
  }
  for (const src of KNOWN_NETWORK_SOURCES) {
    const val = raw[src.id];
    if (
      val === "follow_global" ||
      val === "direct" ||
      val === "system" ||
      val === "manual"
    ) {
      normalized[src.id] = val;
    } else if (val === "auto") {
      normalized[src.id] = "system";
    }
  }
  return normalized;
}

export function resolveEffectiveChannelMode(
  globalMode: GlobalProxyMode,
  overrideMode: SourceProxyOverride,
): GlobalProxyMode {
  return overrideMode === "follow_global" ? globalMode : overrideMode;
}

export function getDefaultNetworkProxySettings(): NetworkProxySettings {
  return {
    global_mode: DEFAULT_GLOBAL_PROXY_MODE,
    manual_host: "127.0.0.1",
    manual_port: 7890,
    source_overrides: getDefaultSourceOverrides(),
  };
}

export interface ParsedManualProxyFields {
  scheme: string;
  host: string;
  port: string;
  hasPersistedUrl: boolean;
}

const SUPPORTED_PROXY_SCHEMES = new Set(["http", "https"]);

export function parseManualProxyFields(rawUrl?: string | null): ParsedManualProxyFields {
  const raw = rawUrl?.trim() || "";
  if (raw) {
    const schemeMatch = raw.match(/^([a-z][a-z0-9+.-]*):\/\/(.+)$/i);
    const scheme = schemeMatch ? schemeMatch[1].toLowerCase() : "http";
    const authority = schemeMatch ? schemeMatch[2] : raw;
    if (SUPPORTED_PROXY_SCHEMES.has(scheme)) {
      const explicitPortMatch = authority.match(/^(?:\[[^\]]+\]|[^/:]+):(\d+)(?:\/.*)?$/);
      try {
        const parsed = new URL(`http://${authority}`);
        const host = parsed.hostname || "127.0.0.1";
        const port = explicitPortMatch?.[1] || parsed.port || "7890";
        return {
          scheme,
          host,
          port,
          hasPersistedUrl: true,
        };
      } catch {
        // Keep defaults when malformed.
      }
    }
  }
  return { scheme: "http", host: "127.0.0.1", port: "7890", hasPersistedUrl: false };
}

export function assembleManualProxyUrl(
  host: string,
  port: string,
  defaultScheme = "http",
): string {
  const trimmedHost = host.trim();
  const trimmedPort = port.trim();
  if (!trimmedHost || !trimmedPort) return "";
  const schemeMatch = trimmedHost.match(/^([a-z][a-z0-9+.-]*):\/\/(.*)$/i);
  const scheme = schemeMatch
    ? schemeMatch[1].toLowerCase()
    : defaultScheme.trim().toLowerCase() || "http";
  const cleanHost = (schemeMatch ? schemeMatch[2] : trimmedHost).replace(/\/+$/, "");
  if (!cleanHost) return "";
  return `${scheme}://${cleanHost}:${trimmedPort}`;
}

function isValidDnsHostname(host: string): boolean {
  const lowered = host.trim().toLowerCase();
  const normalized = lowered.endsWith(".") ? lowered.slice(0, -1) : lowered;
  if (normalized.length === 0 || normalized.length > 253) {
    return false;
  }
  const labels = normalized.split(".");
  return labels.every(
    (label) =>
      label.length >= 1 &&
      label.length <= 63 &&
      /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(label),
  );
}

export function validateProxyUrl(rawUrl: string): {
  ok: boolean;
  normalizedUrl?: string;
  error_zh?: string;
} {
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    return { ok: false, error_zh: t("shared.networkSettings.emptyProxyError") };
  }

  // 1. 检查凭据泄露风险 (user:pass@)
  if (trimmed.includes("@")) {
    return {
      ok: false,
      error_zh: t("shared.networkSettings.credentialsForbiddenError"),
    };
  }

  // 2. 检查协议、RFC 1123/IP 主机名、显式端口及可选单根路径 `/`（与后端 ManualProxy::from_url 保持完全一致）
  const schemeMatch = trimmed.match(/^([a-z][a-z0-9+.-]*):\/\/(.*)$/i);
  const scheme = schemeMatch ? schemeMatch[1].toLowerCase() : "http";
  if (!SUPPORTED_PROXY_SCHEMES.has(scheme)) {
    return { ok: false, error_zh: t("shared.networkSettings.unsupportedSchemeError") };
  }
  const rest = schemeMatch ? schemeMatch[2] : trimmed;
  if (!rest || /[?#]/.test(rest)) {
    return { ok: false, error_zh: t("shared.networkSettings.invalidProxyFormatError") };
  }
  const slashIdx = rest.indexOf("/");
  if (slashIdx !== -1 && slashIdx !== rest.length - 1) {
    return { ok: false, error_zh: t("shared.networkSettings.invalidProxyFormatError") };
  }
  const authority = slashIdx === rest.length - 1 ? rest.slice(0, -1) : rest;
  if (!authority) {
    return { ok: false, error_zh: t("shared.networkSettings.invalidProxyFormatError") };
  }

  const explicitPortMatch = authority.match(/^(?:\[([^\]]+)\]|([^/:]+)):(\d+)$/);
  if (!explicitPortMatch) {
    const bareHost = authority.replace(/^\[|\]$/g, "");
    if (!bareHost) {
      return { ok: false, error_zh: t("shared.networkSettings.invalidProxyFormatError") };
    }
    return {
      ok: false,
      error_zh: t("shared.networkSettings.missingPortError"),
    };
  }

  const portNum = Number(explicitPortMatch[3]);
  if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
    return { ok: false, error_zh: t("shared.networkSettings.invalidPortRangeError") };
  }

  try {
    const parsed = new URL(`${scheme}://${authority}`);
    if (
      parsed.username ||
      parsed.password ||
      parsed.pathname !== "/" ||
      parsed.search ||
      parsed.hash ||
      !parsed.hostname
    ) {
      return { ok: false, error_zh: t("shared.networkSettings.invalidProxyFormatError") };
    }
    const hostname = parsed.hostname;
    const isBracketedIpv6 = hostname.startsWith("[") && hostname.endsWith("]");
    if (!isBracketedIpv6 && !isValidDnsHostname(hostname)) {
      return { ok: false, error_zh: t("shared.networkSettings.invalidProxyFormatError") };
    }
    return {
      ok: true,
      normalizedUrl: `${scheme}://${hostname}:${portNum}`,
    };
  } catch (_e) {
    return { ok: false, error_zh: t("shared.networkSettings.invalidProxyFormatError") };
  }
}

export function normalizeProxyUrl(rawUrl: string): string | null {
  const checked = validateProxyUrl(rawUrl);
  return checked.ok ? (checked.normalizedUrl ?? null) : null;
}

export const PROXY_MODE_OPTIONS: { value: GlobalProxyMode; label_zh: string }[] = [
  { value: "direct", get label_zh() { return t("shared.networkSettings.proxyModes.direct"); } },
  { value: "system", get label_zh() { return t("shared.networkSettings.proxyModes.system"); } },
  { value: "manual", get label_zh() { return t("shared.networkSettings.proxyModes.manual"); } },
];

export const SOURCE_OVERRIDE_OPTIONS: {
  value: SourceProxyOverride;
  label_zh: string;
}[] = [
  { value: "follow_global", get label_zh() { return t("shared.networkSettings.sourceOverrides.follow_global"); } },
  { value: "direct", get label_zh() { return t("shared.networkSettings.sourceOverrides.direct"); } },
  { value: "system", get label_zh() { return t("shared.networkSettings.sourceOverrides.system"); } },
  { value: "manual", get label_zh() { return t("shared.networkSettings.sourceOverrides.manual"); } },
];

/// Project the global mode from persisted settings, preferring `global_mode` when
/// present and falling back cleanly to legacy two-field `{ proxy_enabled, proxy_url }`.
export function projectProxyMode(settings: {
  proxy_enabled: boolean;
  proxy_url: string;
  global_mode?: GlobalProxyMode | null;
}): GlobalProxyMode {
  if (
    settings.global_mode === "direct" ||
    settings.global_mode === "system" ||
    settings.global_mode === "manual"
  ) {
    return settings.global_mode;
  }
  if (!settings.proxy_enabled) return "direct";
  if (!settings.proxy_url || !settings.proxy_url.trim()) return "system";
  return "manual";
}

/// Compatibility helper preserving the persisted fields for a UI mode selection.
export function proxyFieldsForMode(
  mode: GlobalProxyMode,
  manual: { host: string; port: string },
  options?: { preserveManualUrl?: boolean },
): { proxy_enabled: boolean; proxy_url: string } {
  const host = manual.host.trim();
  const port = manual.port.trim();
  const manualUrl = host && port ? `http://${host}:${port}` : "";
  return {
    proxy_enabled: mode !== "direct",
    proxy_url: mode === "manual" || options?.preserveManualUrl ? manualUrl : "",
  };
}

export const PROBE_ERROR_REASONS: Record<string, string> = {
  get timeout() { return t("shared.networkSettings.probeReasons.timeout"); },
  get tls_error() { return t("shared.networkSettings.probeReasons.tls_error"); },
  get transport_unavailable() { return t("shared.networkSettings.probeReasons.transport_unavailable"); },
  get proxy_configuration_rejected() { return t("shared.networkSettings.probeReasons.proxy_configuration_rejected"); },
  get probe_deadline_exceeded() { return t("shared.networkSettings.probeReasons.probe_deadline_exceeded"); },
};


export const TEST_ENDPOINTS = [
  {
    id: "cdse",
    name: "Copernicus Data Space (CDSE)",
    site: "https://dataspace.copernicus.eu/",
  },
  {
    id: "earthdata",
    name: "NASA Earthdata / ASF DAAC",
    site: "https://search.asf.alaska.edu/",
  },
  {
    id: "bhoonidhi",
    name: "ISRO Bhoonidhi Portal",
    site: "https://bhoonidhi.nrsc.gov.in/",
  },
  {
    id: "usgs_m2m",
    name: "USGS EarthExplorer / M2M",
    site: "https://earthexplorer.usgs.gov/",
  },
  {
    id: "mpc",
    name: "Microsoft Planetary Computer (MPC)",
    site: "https://planetarycomputer.microsoft.com/",
  },
  {
    id: "opentopography",
    name: "OpenTopography",
    site: "https://portal.opentopography.org/",
  },
  {
    id: "gee",
    name: "Google Earth Engine (GEE)",
    site: "https://earthengine.google.com/",
  },
  {
    id: "gacos",
    name: "GACOS Generic Atmospheric Correction",
    site: "http://www.gacos.net/",
  },
  {
    id: "comet_licsar",
    name: "COMET-LiCSAR Interferometry Portal",
    site: "https://comet.nerc.ac.uk/COMET-LiCS-portal/",
  },
  {
    id: "public_data",
    name: "Public Data Buckets (GitHub / HuggingFace)",
    site: HUGGINGFACE_SITE,
  },
];

const KNOWN_CHANNEL_SET = new Set<string>(KNOWN_NETWORK_SOURCES.map((s) => s.id));

function matchChannelByUrlOrHost(text: string): SourceChannelId | null {
  const lower = text.toLowerCase();
  if (
    lower.includes("earthengine.googleapis.com") ||
    lower.includes("earthengine-highvolume.googleapis.com") ||
    lower.includes("earthengine.google.com") ||
    lower.includes("storage.googleapis.com") ||
    lower.includes("oauth2.googleapis.com") ||
    lower.includes("accounts.google.com") ||
    lower.includes("www.googleapis.com") ||
    lower.includes(".googleapis.com")
  ) {
    return "gee";
  }
  if (lower.includes("bhoonidhi") || lower.includes("nrsc.gov.in")) {
    return "bhoonidhi";
  }
  if (
    lower.includes("huggingface.co") ||
    lower.includes(".hf.co") ||
    lower.includes("//hf.co") ||
    lower.includes("githubusercontent.com") ||
    lower.includes("github.com")
  ) {
    return "public_data";
  }
  if (
    lower.includes("earthdata.nasa.gov") ||
    lower.includes("asf.alaska.edu") ||
    lower.includes("lpdaac.usgs.gov")
  ) {
    return "earthdata";
  }
  if (lower.includes("dataspace.copernicus.eu")) {
    return "cdse";
  }
  if (
    lower.includes("m2m.cr.usgs.gov") ||
    lower.includes("earthexplorer.usgs.gov") ||
    lower.includes("earthquake.usgs.gov")
  ) {
    return "usgs_m2m";
  }
  if (
    lower.includes("opentopography.org") ||
    lower.includes("opentopo.sdsc.edu") ||
    lower.includes("copernicus-dem-")
  ) {
    return "dem";
  }
  if (lower.includes("gacos.net")) {
    return "gacos";
  }
  if (
    lower.includes("planetarycomputer.microsoft.com") ||
    lower.includes("earth-search.aws.element84.com") ||
    lower.includes("blob.core.windows.net")
  ) {
    return "mpc";
  }
  if (lower.includes("jasmin.ac.uk") || lower.includes("comet.nerc.ac.uk")) {
    return "comet_licsar";
  }
  return null;
}

function matchChannelByToken(raw?: string | null): SourceChannelId | null {
  if (!raw || typeof raw !== "string") return null;
  const token = raw.trim().toLowerCase();
  if (!token) return null;
  if (KNOWN_CHANNEL_SET.has(token)) return token as SourceChannelId;

  if (
    token.startsWith("science.gee.") ||
    token === "google_earth_engine" ||
    token === "earthengine" ||
    token === "gem15" ||
    token === "gem15_public" ||
    token === "gem15_dtm" ||
    token === "gem15_dsm" ||
    token === "google_gem15" ||
    token === "dem.gem15-dtm.v1" ||
    token === "dem.gem15-dsm.v1" ||
    token.includes("gem15") ||
    token.includes("gem-15")
  ) {
    return "gee";
  }
  if (
    token === "fabdem" ||
    token === "fabdem_public" ||
    token === "dem.fabdem.v1" ||
    token === "public_data_buckets" ||
    token === "gem_active_faults" ||
    token === "gaf_db" ||
    token === "geodesy.gem.active-faults.v1" ||
    token === "huggingface" ||
    token === "github" ||
    token.includes("fabdem") ||
    token.includes("active-faults") ||
    token.includes("active_faults")
  ) {
    return "public_data";
  }
  if (
    token === "isro" ||
    token === "isro_bhoonidhi" ||
    token === "nisar_s" ||
    token === "science.nisar.s.ssar.rslc.v1" ||
    token.includes("bhoonidhi") ||
    token.includes("eos04") ||
    token.includes("eos-04")
  ) {
    return "bhoonidhi";
  }
  if (
    token === "asf" ||
    token === "nasa_earthdata" ||
    token === "lpdaac" ||
    token === "nisar_dem_asf" ||
    token === "asf_sentinel1" ||
    token === "asf_nisar" ||
    token === "dem.nisar-dem.v1" ||
    token === "dem.aster-gdem.v3" ||
    token.startsWith("science.nisar.l.") ||
    token === "science.sentinel-1.standard.v1" ||
    token === "science.sentinel-1.slc-burst.v1" ||
    token === "science.alos-2.palsar-2.scansar-l1.1.v1" ||
    token === "science.alos.palsar.v1" ||
    token === "science.ers-1-2.sar.v1" ||
    token === "science.jers-1.sar.v1" ||
    token === "science.radarsat-1.sar.v1" ||
    token === "science.seasat.sar.v1" ||
    token === "science.hls.l30.v2" ||
    token === "science.hls.s30.v2" ||
    token === "science.opera.disp-s1.v1" ||
    token === "science.aria.s1-gunw.v1" ||
    token === "ionospheric.igs.gim.v1" ||
    token === "science.modis.ndvi.v1" ||
    token === "science.nasa.black-marble.v1" ||
    token === "science.nasa.emit.l2a.v1" ||
    token === "science.nasa.ecostress.l2t.v1"
  ) {
    return "earthdata";
  }
  if (
    token === "copernicus" ||
    token === "science.sentinel-2.l2a.v1" ||
    token === "science.sentinel-2.l1c.v1" ||
    token === "science.sentinel-3.standard.v1" ||
    token === "orbit.sentinel-1.poeorb.v1" ||
    token === "atmospheric.sentinel-5p.l2.v1"
  ) {
    return "cdse";
  }
  if (
    token === "usgs" ||
    token === "earthexplorer" ||
    token === "m2m" ||
    token === "science.landsat.c2-l2.v1" ||
    token === "event.usgs.earthquake.v1"
  ) {
    return "usgs_m2m";
  }
  if (
    token === "planetary_computer" ||
    token === "planetarycomputer" ||
    token === "earth_search" ||
    token === "element84" ||
    token.startsWith("science.mpc.") ||
    token === "science.esa.worldcover.v1" ||
    token === "science.jrc.gsw.v1" ||
    token === "science.alos.palsar-mosaic.v1"
  ) {
    return "mpc";
  }
  if (
    token === "opentopography" ||
    token === "copernicus_aws" ||
    token === "copernicus_dem" ||
    token === "cop30" ||
    token === "cop90" ||
    token === "dem.cop30.v1" ||
    token === "dem.cop90.v1" ||
    token === "dem.nasadem.v1" ||
    token === "dem.srtm-gl3.v1" ||
    token === "dem.srtm-gl1.v1" ||
    token === "dem.aw3d30.v1" ||
    token === "dem.srtm-gl1-ellipsoidal.v1" ||
    token === "dem.aw3d30-ellipsoidal.v1"
  ) {
    return "dem";
  }
  if (token === "atmospheric.gacos.ztd.v1" || token.includes("gacos")) {
    return "gacos";
  }
  if (
    token === "licsar" ||
    token === "comet.licsar.portal" ||
    token === "sar.comet.licsar.interferogram.v1" ||
    token === "science.comet.licsar.v1" ||
    token === "open_geodata.comet_licsar" ||
    token.includes("licsar")
  ) {
    return "comet_licsar";
  }
  return null;
}

export interface NetworkChannelLookupContext {
  channelId?: string | null;
  demSource?: string | null;
  providerId?: string | null;
  datasetId?: string | null;
  resourceId?: string | null;
  errorText?: string | null;
}

export function resolveNetworkChannelForContext(
  ctx: NetworkChannelLookupContext,
): SourceChannelId | null {
  if (ctx.channelId) {
    const direct = matchChannelByToken(ctx.channelId);
    if (direct) return direct;
  }
  if (ctx.errorText) {
    const fromUrl = matchChannelByUrlOrHost(ctx.errorText);
    if (fromUrl) return fromUrl;
  }
  for (const specific of [ctx.datasetId, ctx.resourceId, ctx.demSource]) {
    const matched = matchChannelByToken(specific);
    if (matched === "gee" || matched === "public_data") {
      return matched;
    }
  }
  for (const candidate of [
    ctx.demSource,
    ctx.providerId,
    ctx.datasetId,
    ctx.resourceId,
  ]) {
    const matched = matchChannelByToken(candidate);
    if (matched) return matched;
  }
  return null;
}

const NON_TRANSPORT_CODE_RE =
  /(?:^DL00[1234]$|_AUTH_|_UNAUTHORIZED$|_FORBIDDEN$|_LOGIN_REQUIRED$|_CREDENTIALS_MISSING$|INVALID_ARGUMENT|VALIDATION|^AOI_|^DISK_|^STORAGE_|NOT_WRITABLE|CANCELLED|CANCELED)/i;

const NON_TRANSPORT_MESSAGE_RE =
  /(?:\b401\b|\b403\b|\b404\b|\b429\b|unauthorized|forbidden|未登录|需要登录|凭据缺失|账号未配置|空间不足|磁盘不可写|已取消|参数无效|请选择研究区|ログインが必要|認証失敗)/i;

const TRANSPORT_CODE_RE =
  /(?:TIMEOUT|TRANSPORT|NETWORK|CONNECT|TLS|SSL|DNS|UNREACHABLE|UPSTREAM_UNAVAILABLE|JASMIN_UNAVAILABLE|CONNECTION_RESET|EOF|GEE_OAUTH_TOKEN_EXCHANGE_REQUEST_FAILED|GEE_OAUTH_TOKEN_EXCHANGE_NETWORK_ERROR|SSRF_REJECTED_PRIVATE_OR_UNRESOLVED_HOST)/i;

const TRANSPORT_MESSAGE_RE =
  /(?:dns|failed to lookup address|nodename nor servname|name or service not known|no such host|getaddrinfo|域名解析|无法解析|connection reset|tcp reset|econnreset|econnrefused|connection refused|connection closed before message|unexpected eof|broken pipe|network is unreachable|no route to host|error sending request|client error \(connect\)|tcp connect error|GEE_OAUTH_TOKEN_EXCHANGE_REQUEST_FAILED|GEE_OAUTH_TOKEN_EXCHANGE_NETWORK_ERROR|SSRF_REJECTED_PRIVATE_OR_UNRESOLVED_HOST|连接重置|连接被重置|连接失败|连接中断|拒绝连接|网络不可达|无法连接|无法建立连接|连接暂时失败|服务不可达|timed?\s*out|etimedout|deadline elapsed|超时|タイムアウト|tls|ssl|handshake|certificate|invalid peer certificate|unexpected message|握手失败|证书|ハンドシェイク|接続できません|ネットワークに到達)/i;

export function isNetworkTransportFailure(input: {
  codes?: readonly (string | null | undefined)[] | null;
  message?: string | null;
}): boolean {
  const codes = (input.codes ?? [])
    .filter((c): c is string => typeof c === "string" && c.trim().length > 0)
    .map((c) => c.trim());
  const msg = typeof input.message === "string" ? input.message.trim() : "";

  if (codes.some((c) => NON_TRANSPORT_CODE_RE.test(c))) {
    return false;
  }
  if (msg && NON_TRANSPORT_MESSAGE_RE.test(msg) && !/tls|ssl|dns|handshake|reset|econn/i.test(msg)) {
    return false;
  }
  if (codes.some((c) => TRANSPORT_CODE_RE.test(c))) {
    return true;
  }
  if (msg && TRANSPORT_MESSAGE_RE.test(msg)) {
    return true;
  }
  return false;
}

export function shouldOfferSwitchToSystemProxyRetry(params: {
  globalMode: GlobalProxyMode;
  sourceOverrides?: Record<string, string | undefined> | null;
  channelId: SourceChannelId | null;
  codes?: readonly (string | null | undefined)[] | null;
  message?: string | null;
}): boolean {
  if (!params.channelId) return false;
  const normalized = normalizeSourceOverrides(params.sourceOverrides);
  const effective = resolveEffectiveChannelMode(
    params.globalMode,
    normalized[params.channelId],
  );
  if (effective !== "direct") return false;
  return isNetworkTransportFailure({
    codes: params.codes,
    message: params.message,
  });
}
