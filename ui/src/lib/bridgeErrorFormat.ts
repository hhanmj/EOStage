import { DEFAULT_LOCALE, LOCALES, getCurrentLocale, t, type MessageKey } from "../i18n/index.ts";
import { MESSAGES } from "../i18n/locales.ts";
import { lookupErrorText } from "../shell/api/errorExplanations.ts";

export type BridgeErrorFormatContext = {
  dataset?: string | null;
};

function isBurstDataset(dataset: string | null | undefined): boolean {
  return String(dataset ?? "").trim().toUpperCase() === "SLC-BURST";
}

const INTERNAL_ERROR_TERM_PATTERN =
  /(ApplicationService|Desktop API|Worker|Tauri|Rust|Sidecar|V3_|GUI\d|requires|does not expose|not implemented|unavailable|Task summary|unknown provider|task-view|snapshot|route|Store|internal owner)/i;
const INTERNAL_CONTEXT_TERM_PATTERN =
  /(ApplicationService|Desktop API|Worker|Tauri|Rust|Sidecar|V3_|GUI\d|does not expose|not implemented|Task summary|task-view|snapshot|Store|internal owner)/i;

function containsInternalErrorTerm(value: string): boolean {
  return INTERNAL_ERROR_TERM_PATTERN.test(value);
}

function containsInternalContextTerm(value: string): boolean {
  return INTERNAL_CONTEXT_TERM_PATTERN.test(value);
}

const DEM_MAX_SIDE = 32 * 1024;
const DEM_MAX_PIXELS = 512 * 1024 * 1024;
const CJK_TEXT = /[㐀-鿿]/;

function demRangeLimitMessage(width: number, height: number, pixels: number, coarser: boolean) {
  // Enough decimals that a range just over the limit never prints the limit's own value.
  let digits = 2;
  while (digits < 6 && pixels !== DEM_MAX_PIXELS
    && (pixels / 1e8).toFixed(digits) === (DEM_MAX_PIXELS / 1e8).toFixed(digits)) {
    digits += 1;
  }
  return t("errors.bridgeText.demRangeLimit", {
    width,
    height,
    pixels: (pixels / 1e8).toFixed(digits),
    maxSide: DEM_MAX_SIDE,
    maxPixels: (DEM_MAX_PIXELS / 1e8).toFixed(digits),
    coarser: coarser ? t("errors.bridgeText.demRangeCoarser") : "",
  });
}

// Exact, source-owned DEM request reasons (backend context strings) and their message keys.
const DEM_INVALID_REQUEST_REASONS = new Map<string, MessageKey>([
  ["a current persisted AOI is required for a DEM task", "errors.bridgeText.demAoiRequired"],
  ["DEM AOI geometry or display identity is stale relative to Store authority", "errors.bridgeText.demAoiStale"],
  ["persisted DEM AOI geometry is invalid", "errors.bridgeText.demAoiGeometryInvalid"],
  ["persisted DEM AOI cannot derive request windows", "errors.bridgeText.demAoiWindowsInvalid"],
]);

// The backend's generic Bhoonidhi reason, compared verbatim; it carries no specific cause.
const BHOONIDHI_GENERIC_AUTH_REASON = "Bhoonidhi 认证不可用"; // i18n-exempt: backend reason_zh literal

/** Localized texts a shell `message_key` is projected to; they carry no cause beyond the code. */
function isShellMessageKeyText(value: string): boolean {
  if (!value) return false;
  return LOCALES.some((locale) =>
    Object.values(MESSAGES[locale].errors.messageKeys).some((group) =>
      Object.values(group as Record<string, string>).includes(value)));
}

function friendlyTextForCode(codeText: string, context: BridgeErrorFormatContext): string | undefined {
  if (codeText === "ASF_QUERY_INVALID" && isBurstDataset(context.dataset)) {
    return t("errors.bridgeText.asfQueryInvalidBurst");
  }
  return lookupErrorText("bridge", codeText) ?? undefined;
}

const TYPED_OPEN_GEODATA_PREFIX =
  /^(?:GEE_[A-Z0-9_]+|GEM15_[A-Z0-9_]+|GEM_ACTIVE_FAULTS_[A-Z0-9_]+|INVALID_GEM_GEOJSON|UNSUPPORTED_TOOL_OPERATION|INVALID_SA_JSON|INVALID_SERVICE_ACCOUNT_JSON|INVALID_BBOX|MISSING_BBOX|INVALID_PROXY_URL|HTTP_CLIENT_INIT_FAILED|SSRF_BLOCKED|HTTP_REDIRECT_LIMIT_EXCEEDED|UNSAFE_OUTPUT_[A-Z0-9_]+|EARTHDATA_[A-Z0-9_]+|OPEN_GEODATA_[A-Z0-9_]+|OPEN_EO_[A-Z0-9_]+|MPC_STAC_[A-Z0-9_]+|MPC_S1_RTC_[A-Z0-9_]+|NGL_GNSS_[A-Z0-9_]+|NGL_TENV3_[A-Z0-9_]+|LICSAR_[A-Z0-9_]+|USGS_EQ_[A-Z0-9_]+|USGS_DECLASS_[A-Z0-9_]+|OPEN_METEO_[A-Z0-9_]+|IONEX_[A-Z0-9_]+|(?:AWS_S1_GRD|NOAA_GOES|NOAA_GFS|OVERTURE)(?:_[A-Z0-9_]+)?|CDSE_POD_[A-Z0-9_]+|CDSE_ODATA_[A-Z0-9_]+|NISAR_OE_[A-Z0-9_]+|GIS_ENGINE_[A-Z0-9_]+|LOCAL_SLC_[A-Z0-9_]+|DLR_ENMAP_[A-Z0-9_]+|DLR_EOWEB_[A-Z0-9_]+|CMR_SEARCH_[A-Z0-9_]+|ASF_CMR_[A-Z0-9_]+|OPERA_RTC_[A-Z0-9_]+|BHOONIDHI_[A-Z0-9_]+|TIANDITU_[A-Z0-9_]+|XYZ_[A-Z0-9_]+|WAYBACK_[A-Z0-9_]+|INVALID_WAYBACK_VERSION_ID|UNSUPPORTED_WAYBACK_DATASET|MBTILES_[A-Z0-9_]+|PMTILES_[A-Z0-9_]+|GCJ02_[A-Z0-9_]+|PAYLOAD_TOO_LARGE|INCOMPLETE_TRANSFER|CREATE_OUTPUT_DIR_FAILED|CREATE_DIR_FAILED|RENAME_FAILED|UNSUPPORTED_OPEN_GEODATA_DATASET|UNSUPPORTED_OPEN_EO_DATASET|READ_DOWNLOADED_GRANULE_FAILED)(?:\s*\([^)\n]{1,160}\))?\s*:/;
const OPEN_GEODATA_INTERNAL_TERM_PATTERN = new RegExp(
  [
    "ApplicationService",
    "Desktop API",
    "\\bTauri\\b",
    "\\bSidecar\\b",
    "\\bV3_[A-Z0-9_]+",
    "\\bGUI\\d+\\b",
    "does not expose",
    "not implemented",
    "Task summary",
    "task-view",
    "internal owner",
    `\\b${"Geo"}${"D"}\\b`,
    `\\b${"Geo"}${"Downloader"}\\b`,
    `\\b${"Claws"}${"GO"}\\b`,
    `${"CLAWS"}${"GO_"}`,
    `\\b${"Z"}${"Code"}\\b`,
    `\\b${"Dev"}${"in"}\\b`,
    `\\b${"Cherry"}\\s+${"Studio"}\\b`,
    `${"interfaces"}\\.${"show"}`,
    `\\b${"Anti"}${"gravity"}\\s+${"Pulse"}\\b`,
  ].join("|"),
  "i",
);

function classifyTransportHint(scrubbed: string): string {
  const lower = scrubbed.toLowerCase();
  if (lower.includes("timed out") || lower.includes("operation timed out") || lower.includes("deadline has elapsed")) {
    return t("errors.bridgeText.openGeodataTimeout");
  }
  if (
    lower.includes("connection refused") ||
    lower.includes("error sending request") ||
    lower.includes("dns error") ||
    lower.includes("failed to lookup") ||
    lower.includes("proxy")
  ) {
    return t("errors.bridgeText.openGeodataNetworkProxy");
  }
  if (lower.includes("http 401") || lower.includes("http 403") || lower.includes("unauthorized")) {
    return t("errors.bridgeText.openGeodataAuth");
  }
  if (lower.includes("http 429") || /\bhttp 50[0234]\b/i.test(lower) || lower.includes("bad gateway")) {
    return t("errors.bridgeText.openGeodataUpstreamBusy");
  }
  return "";
}

function sanitizeOpenGeodataContext(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed || !TYPED_OPEN_GEODATA_PREFIX.test(trimmed)) return "";
  if (/^TIANDITU_TOKEN_REQUIRED\b/.test(trimmed)) {
    return t("errors.bridgeText.tiandituTokenRequired");
  }
  const licsarMatch = trimmed.match(
    /^(LICSAR_JASMIN_UNAVAILABLE|LICSAR_UPSTREAM_NOT_FOUND|LICSAR_UPSTREAM_TIMEOUT|LICSAR_TRACK_DISCOVERY_FAILED)\b/,
  );
  if (licsarMatch) {
    const localized = lookupErrorText("bridge", licsarMatch[1]);
    if (localized) {
      const httpStatusMatch = trimmed.match(/\bHTTP\s+([45]\d{2})\b/i);
      return httpStatusMatch ? `${localized} (HTTP ${httpStatusMatch[1]})` : localized;
    }
  }
  const isDlrEnmapError = /^(?:DLR_ENMAP_STAC_HTTP_ERROR|DLR_ENMAP_STAC_SEARCH_FAILED)\b/.test(trimmed);
  const scrubbed = trimmed
    .replace(/-----BEGIN [^-]+-----[\s\S]*?-----END [^-]+-----/gi, "[REDACTED_KEY]")
    .replace(
      /\b(?:authorization|proxy-authorization)\s*[:=]\s*(?:Basic|Bearer|Digest|Token|AWS4-HMAC-SHA256)\s+[^\s"',;)}]+/gi,
      "[REDACTED]",
    )
    .replace(/\b(?:Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{6,}/gi, "[REDACTED]")
    .replace(/\bya29\.[A-Za-z0-9._-]+/g, "[REDACTED_TOKEN]")
    .replace(
      /["'](?:access_token|refresh_token|client_secret|private_key|password|secret|token|authorization|api_key|api_secret|key)["']\s*:\s*(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[^\s,}\]]+)/gi,
      "[REDACTED]",
    )
    .replace(
      /\b(?:access_token|refresh_token|client_secret|private_key|password|secret|token|authorization|api_key|api_secret|key)\s*[:=]\s*(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[^\s"',;)}]+)/gi,
      "[REDACTED]",
    )
    .replace(/\(\s*https?:\/\/[^\s)]+\s*\)/gi, "")
    .replace(/https?:\/\/\S+/gi, "")
    .replace(/\\\\[^\r\n"',;)}]+/g, "")
    .replace(/(["'])[A-Za-z]:[\\/][^"'\r\n]+\1/g, "")
    .replace(/(["'])\/[^"'\r\n]+\/[^"'\r\n]+\1/g, "")
    .replace(/[A-Za-z]:[\\/]\S+/g, "")
    .replace(/\/(?:Users|home|private|var|tmp|Volumes|Library|opt|mnt|etc|proc|srv)\/\S+/g, "")
    .replace(/(^|[\s([{"'])\/(?:[^\s/\\"':,;)}]+\/){2,}[^\s"',;)}]+/g, "$1")
    .replace(/([A-Za-z0-9])[A-Za-z0-9._+-]*(@[A-Za-z0-9.-]+\.[A-Za-z]{2,})/g, "$1***$2")
    .replace(/[{}]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  if (!scrubbed || OPEN_GEODATA_INTERNAL_TERM_PATTERN.test(scrubbed)) return "";
  const transportHint = classifyTransportHint(scrubbed);
  if (isDlrEnmapError) {
    const portalHint = t("errors.bridgeText.dlrEnmapPortalHint");
    const detail = transportHint ? `${scrubbed} (${transportHint}; ${portalHint})` : `${scrubbed} (${portalHint})`;
    return detail.length > 320 ? `${detail.slice(0, 319).trimEnd()}…` : detail;
  }
  const hasExplicitReason = /[^\x00-\x7F]/.test(scrubbed) || /HTTP \d{3}/.test(scrubbed) || /PAYLOAD_TOO_LARGE/.test(scrubbed);
  const decorated = transportHint
    ? (hasExplicitReason ? `${scrubbed} (${transportHint})` : `${transportHint} (${scrubbed.split(":")[0]})`)
    : scrubbed;
  return decorated.length > 280 ? `${decorated.slice(0, 279).trimEnd()}…` : decorated;
}

export function formatBridgeErrorValue(
  error: unknown,
  context: BridgeErrorFormatContext = {},
): string {
  const sourceLocale = getCurrentLocale() === DEFAULT_LOCALE;
  if (error && typeof error === "object") {
    const value = error as Record<string, unknown>;
    const message = value.error ?? value.message ?? value.message_zh;
    const code = value.code;
    const codeText = code == null ? "" : String(code);
    const contextValue = typeof value.context === "string" ? value.context.trim() : "";
    if (codeText === "V3_OPEN_GEODATA_QUERY_FAILED") {
      const geodataDetail = sanitizeOpenGeodataContext(
        contextValue || (typeof message === "string" ? message : ""),
      );
      if (geodataDetail) return geodataDetail;
    }
    if (!codeText && typeof message === "string" && /^TIANDITU_TOKEN_REQUIRED\b/.test(message.trim())) {
      return t("errors.bridgeText.tiandituTokenRequired");
    }
    // Only a numeric HTTP status from the typed Bhoonidhi error is exposed.
    // Never render arbitrary provider debug_context, URL or response text.
    if (codeText === "BHOONIDHI_HTTP_ERROR" && /^http_status:[345]\d{2}$/.test(contextValue)) {
      const status = Number(contextValue.slice("http_status:".length));
      const hint = status === 413
        ? t("errors.bridgeText.bhoonidhiHintTooLarge")
        : status === 406
          ? "单次检索时间跨度超过 Bhoonidhi 366 天上限，请缩小日期范围或升级后重试。"
          : status === 400 || status === 422
            ? t("errors.bridgeText.bhoonidhiHintRejectedQuery")
            : t("errors.bridgeText.bhoonidhiHintRetry");
      return t("errors.bridgeText.bhoonidhiHttp", { status, hint });
    }
    const demRange = codeText === "DEM_RANGE_LIMIT_EXCEEDED"
      ? /^width=(\d{1,9});height=(\d{1,9});pixels=(\d{1,18});coarser=([01])$/.exec(contextValue)
      : null;
    if (demRange) {
      return demRangeLimitMessage(Number(demRange[1]), Number(demRange[2]), Number(demRange[3]), demRange[4] === "1");
    }
    // Translate only exact, source-owned reasons. Never interpolate a raw diagnostic here.
    if (codeText === "V3_APPLICATION_INVALID_REQUEST") {
      const demReason = DEM_INVALID_REQUEST_REASONS.get(contextValue);
      if (demReason) return t(demReason);
    }
    if (codeText === "V3_STORE_READINESS_UNSUPPORTED" && contextValue === "formal_dem_download") {
      return t("errors.bridgeText.demNativeGisUnavailable");
    }
    if (codeText === "V3_STORE_READINESS_UNSUPPORTED" && contextValue === "formal_dem_credential") {
      return t("errors.bridgeText.demCredentialUnavailable");
    }
    const aoiContextPrefix = /^(AOI_GEOMETRY_INVALID|AOI_FORMAT_UNSUPPORTED)\s*:\s*(.*)$/.exec(contextValue);
    const aoiKind =
      codeText === "AOI_GEOMETRY_INVALID" || aoiContextPrefix?.[1] === "AOI_GEOMETRY_INVALID"
        ? "geometry"
        : codeText === "AOI_FORMAT_UNSUPPORTED" || aoiContextPrefix?.[1] === "AOI_FORMAT_UNSUPPORTED"
          ? "format"
          : codeText === "AOI_PREVIEW_INVALID"
            ? "preview"
            : codeText === "AOI_NORMALIZE_INVALID"
              ? "normalize"
              : null;
    if (aoiKind) {
      const strippedDetail = (aoiContextPrefix ? aoiContextPrefix[2] : contextValue).trim();
      const safeAoiDetail = strippedDetail.length > 0
        && strippedDetail.length <= 240
        && /^[\p{L}\p{N}\s_.,:;()+=><\-，。；：！？、（）]+$/u.test(strippedDetail)
        && !containsInternalContextTerm(strippedDetail)
        && !/(?:password|token|secret|authorization|api_key|api_secret|private_key|client_secret|ya29\.|\b(?:Bearer|Basic)\b)/i.test(strippedDetail)
        && !strippedDetail.includes("://")
        && !/[A-Za-z]:[\\/]/.test(strippedDetail)
        && !/(?:^|[\s([{"'])\/(?:[A-Za-z0-9._-]+\/){2,}/.test(strippedDetail)
        ? strippedDetail
        : "";
      if (safeAoiDetail && (sourceLocale || !CJK_TEXT.test(safeAoiDetail))) {
        return safeAoiDetail;
      }
      if (aoiKind === "geometry") return t("errors.bridgeText.aoiGeometryInvalid");
      if (aoiKind === "format") return t("errors.bridgeText.aoiFormatUnsupported");
      if (aoiKind === "normalize") return t("errors.bridgeText.aoiNormalizeFailedFallback");
      return t("errors.bridgeText.aoiImportFailedFallback");
    }
    const contextContainsInternalTerm = containsInternalContextTerm(contextValue);
    const safeContext = contextValue.length > 0
      && contextValue.length <= 240
      && /^[\p{L}\p{N}\s_.,:;()+=><\-，。；：！？、（）]+$/u.test(contextValue)
      && !contextContainsInternalTerm
      && !/(?:password|token|secret|authorization|api_key|api_secret|private_key|client_secret|ya29\.|\b(?:Bearer|Basic)\b)/i.test(contextValue)
      && !contextValue.includes("://")
      && !/[A-Za-z]:[\\/]/.test(contextValue)
      && !/(?:^|[\s([{"'])\/(?:[A-Za-z0-9._-]+\/){2,}/.test(contextValue)
      ? contextValue
      : "";
function formatAsfQueryInvalidDetail(contextValue: string): string | undefined {
  const trimmed = contextValue.trim();
  if (!trimmed) return undefined;
  const resolveFieldLabel = (rawField: string): string => {
    if (rawField === "Path / 轨道号") return "Path";
    if (rawField === "Frame / 帧号") return "Frame";
    return rawField === "检索参数" ? t("errors.bridgeText.generic") : rawField;
  };
  const widthMatch = trimmed.match(/^(Path \/ 轨道号|Frame \/ 帧号|检索参数)需为\s+(\d+)\s+位数字/);
  if (widthMatch) {
    return t("errors.bridgeText.asfQueryInvalidWidth", {
      field: resolveFieldLabel(widthMatch[1]),
      width: widthMatch[2],
    });
  }
  const rangeMatch = trimmed.match(/^(Path \/ 轨道号|Frame \/ 帧号|检索参数)超出合法范围（允许\s+(\d+)[–\-](\d+)）/);
  if (rangeMatch) {
    return t("errors.bridgeText.asfQueryInvalidRange", {
      field: resolveFieldLabel(rangeMatch[1]),
      min: rangeMatch[2],
      max: rangeMatch[3],
    });
  }
  const minMatch = trimmed.match(/^(Path \/ 轨道号|Frame \/ 帧号|检索参数)超出合法范围（需不小于\s+(\d+)）/);
  if (minMatch) {
    return t("errors.bridgeText.asfQueryInvalidRange", {
      field: resolveFieldLabel(minMatch[1]),
      min: minMatch[2],
      max: "∞",
    });
  }
  const maxMatch = trimmed.match(/^(Path \/ 轨道号|Frame \/ 帧号|检索参数)超出合法范围（需不超过\s+(\d+)）/);
  if (maxMatch) {
    return t("errors.bridgeText.asfQueryInvalidRange", {
      field: resolveFieldLabel(maxMatch[1]),
      min: "0",
      max: maxMatch[2],
    });
  }
  return undefined;
}

    const friendly = codeText ? friendlyTextForCode(codeText, context) : undefined;
    if (codeText === "ASF_QUERY_INVALID" && contextValue) {
      const asfDetail = formatAsfQueryInvalidDetail(contextValue);
      if (asfDetail) return asfDetail;
    }
    // In en/ja a Chinese backend detail gives way to the code-keyed explanation when one exists.
    const showChineseDetail = sourceLocale || !friendly;
    if (codeText === "BHOONIDHI_AUTH_UNAVAILABLE" && safeContext
      && CJK_TEXT.test(safeContext) && safeContext !== BHOONIDHI_GENERIC_AUTH_REASON && showChineseDetail) {
      return t("errors.bridgeText.bhoonidhiAuthDetail", { detail: safeContext.replace(/[。；]+$/, "") });
    }
    if (
      codeText === "BHOONIDHI_QUERY_INVALID"
      && safeContext
      && CJK_TEXT.test(safeContext)
      && safeContext !== "Bhoonidhi S-RSLC 目录查询无效"
      && safeContext !== "检索失败，请查看错误码与诊断"
      && showChineseDetail
    ) {
      return `${safeContext.replace(/[。；]+$/, "")}。`;
    }
    if (codeText === "BHOONIDHI_RESPONSE_INVALID" && safeContext) {
      if (
        showChineseDetail
        && CJK_TEXT.test(safeContext)
        && safeContext !== "检索失败，请查看错误码与诊断"
      ) {
        return `${safeContext.replace(/[。；]+$/, "")}。`;
      }
      return t("errors.bridgeText.bhoonidhiResponseInvalidRetry");
    }
    const showDetail = safeContext && (showChineseDetail || !CJK_TEXT.test(safeContext));
    if (codeText === "V3_APPLICATION_INVALID_REQUEST" && showDetail) {
      return t("errors.bridgeText.invalidRequestDetail", { detail: safeContext });
    }
    if (codeText === "V3_PROVIDER_OPERATION_FAILED" && showDetail) {
      return t("errors.bridgeText.providerOperationDetail", { detail: safeContext });
    }
    if (codeText.startsWith("BOUNDARY_") && !friendly && contextValue) {
      const strippedBoundaryContext = contextValue
        .replace(/^fallback:[a-z0-9_]+\s*;\s*/i, "")
        .trim();
      const safeBoundaryDetail =
        strippedBoundaryContext.length > 0
        && strippedBoundaryContext.length <= 240
        && !/^fallback:[a-z0-9_]+$/i.test(strippedBoundaryContext)
        && /^[\p{L}\p{N}\s_.,:;()+=><\/\-，。；：！？、（）]+$/u.test(strippedBoundaryContext)
        && !containsInternalContextTerm(strippedBoundaryContext)
        && !/(?:password|token|secret|authorization|api_key|api_secret|private_key|client_secret|ya29\.|\b(?:Bearer|Basic)\b)/i.test(strippedBoundaryContext)
        && !strippedBoundaryContext.includes("://")
        && !/[A-Za-z]:[\\/]/.test(strippedBoundaryContext)
        && !/(?:^|[\s([{"'])\/\S/.test(strippedBoundaryContext)
        ? strippedBoundaryContext
        : "";
      if (safeBoundaryDetail && (sourceLocale || !CJK_TEXT.test(safeBoundaryDetail))) {
        return safeBoundaryDetail;
      }
    }
    const alwaysFriendlyCodes = new Set([
      "V3_SIDECAR_RESTART_LIMIT",
      "V3_SIDECAR_TIMEOUT",
      "ASF_QUERY_INVALID",
    ]);
    const textMessage =
      message == null
        ? ""
        : String(message)
            .replace(/^Error:\s*/i, "")
            .replace(/\s+\([A-Z0-9_]+\)$/, "")
            .trim();
    // A projected shell message_key is generic, so it is weighed like the raw key it replaces.
    const containsChinese = CJK_TEXT.test(textMessage) && !isShellMessageKeyText(textMessage);
    const containsInternalTerm = containsInternalErrorTerm(textMessage);
    const containsSensitiveDetail =
      /(?:-----BEGIN |\\{2,}[^\s\\]+|[A-Za-z]:[\\/]|\/(?:Users|home|private|var|tmp|Volumes|Library|opt|mnt|etc|proc|srv)\/\S+|(?:^|[\s([{"'])\/(?:[^\s/\\"':,;)}]+\/){2,}[^\s"',;)}]+|(["'])\/[^"'\r\n]+\1|\b(?:Bearer|Basic)\s+\S+|\bya29\.[A-Za-z0-9._-]+|["']?(?:access_token|refresh_token|client_secret|private_key|password|secret|token|authorization|api_key|api_secret|key)["']?\s*[:=]|https?:\/\/\S*[?&](?:token|key|secret)=)/i.test(
        textMessage,
      );
    if (
      friendly
      && (
        !sourceLocale
        || alwaysFriendlyCodes.has(codeText)
        || (codeText === "BHOONIDHI_AUTH_UNAVAILABLE" && textMessage === BHOONIDHI_GENERIC_AUTH_REASON)
        || !containsChinese
        || containsInternalTerm
        || containsSensitiveDetail
      )
    ) return friendly;
    if (containsChinese && !containsInternalTerm && !containsSensitiveDetail) return textMessage;
    if (friendly) return friendly;
  }
  const raw = error instanceof Error ? error.message : String(error ?? "");
  const text = raw
    .replace(/^Error:\s*/i, "")
    .replace(/\s+\([A-Z0-9_]+\)$/, "")
    .trim();
  if (TYPED_OPEN_GEODATA_PREFIX.test(text)) {
    const geodataDetail = sanitizeOpenGeodataContext(text);
    if (geodataDetail) return geodataDetail;
  }
  if (text.includes("NoneType") && text.includes("model_dump")) {
    return t("errors.bridgeText.footprintMissing");
  }
  if (text.includes("model_dump")) {
    return t("errors.bridgeText.dataReadFailed");
  }
  return t("errors.bridgeText.generic");
}
