import { getCurrentLocale } from "../i18n/index.ts";
import type { Locale } from "../i18n/types.ts";

export interface CustomTileHeadersParseResult {
  headers: Record<string, string>;
  error: string | null;
}

export type OvitalTemplateParseResult =
  | {
      ok: true;
      urlTemplate: string;
      coordSys: "auto" | "wgs84" | "gcj02";
      headersText: string;
      name?: string;
      maxZoom?: number;
    }
  | {
      ok: false;
      error: string;
    };

const BLOCKED_CUSTOM_HEADER_NAMES = new Set([
  "host",
  "content-length",
  "transfer-encoding",
  "connection",
  "keep-alive",
  "upgrade",
  "te",
  "proxy-authorization",
  "proxy-connection",
]);

const MAX_CUSTOM_HEADERS = 12;

type OvitalErrorLocale = "zh-CN" | "en" | "ja";

function resolveOvitalLocale(locale?: Locale | string | null): OvitalErrorLocale {
  const raw = String(locale ?? getCurrentLocale() ?? "zh-CN").trim().toLowerCase();
  if (raw.startsWith("en")) return "en";
  if (raw.startsWith("ja")) return "ja";
  return "zh-CN";
}

const OVITAL_MESSAGES: Record<
  OvitalErrorLocale,
  {
    headerInvalidLine: (line: number) => string;
    headerInvalidName: (key: string) => string;
    headerBlocked: (key: string) => string;
    headerInvalidValue: (key: string) => string;
    headerTooMany: (max: number) => string;
    urlMustUseHttps: string;
    urlMustStartHttps: string;
    urlUnsafeChars: string;
    urlMalformedStructure: string;
    urlEmbeddedCredentials: string;
    urlMissingPlaceholders: string;
    emptyTemplateInput: string;
    invalidJson: string;
    noValidMapObject: string;
  }
> = {
  "zh-CN": {
    headerInvalidLine: (line) => `第 ${line} 行请求头格式无效（应为 Key: Value）`,
    headerInvalidName: (key) => `请求头名称 “${key}” 无效`,
    headerBlocked: (key) => `禁止覆盖传输控制头 “${key}”`,
    headerInvalidValue: (key) => `请求头 “${key}” 的值过长或包含非法字符`,
    headerTooMany: (max) => `最多允许 ${max} 项自定义请求头`,
    urlMustUseHttps: "模板 URL 必须使用 https://（后端安全策略拒绝明文 http://）",
    urlMustStartHttps: "模板 URL 必须以 https:// 开头",
    urlUnsafeChars: "模板 URL 包含空格、控制字符或非法符号（< > \" ' `）",
    urlMalformedStructure: "模板 URL 格式无效或缺少有效主机名",
    urlEmbeddedCredentials: "模板 URL 禁止内嵌用户名或密码凭据（user:pass@）",
    urlMissingPlaceholders: "模板 URL 缺少必需的 {z}、{x}、{y}（或 {-y} / {q}）坐标占位符",
    emptyTemplateInput: "请先粘贴奥维自定义图源 JSON 或模板链接",
    invalidJson: "JSON 格式解析失败，请确认粘贴的模板内容完整",
    noValidMapObject: "未在模板 JSON 中找到有效的图源配置对象",
  },
  en: {
    headerInvalidLine: (line) => `Line ${line}: invalid header syntax (expected Key: Value)`,
    headerInvalidName: (key) => `Invalid HTTP header name "${key}"`,
    headerBlocked: (key) => `Overriding transport header "${key}" is not allowed`,
    headerInvalidValue: (key) => `Header "${key}" value is too long or contains illegal characters`,
    headerTooMany: (max) => `At most ${max} custom HTTP headers are allowed`,
    urlMustUseHttps: "Template URL must use https:// (plaintext http:// is blocked by security policy)",
    urlMustStartHttps: "Template URL must start with https://",
    urlUnsafeChars: "Template URL contains whitespace, control characters, or disallowed symbols (< > \" ' `)",
    urlMalformedStructure: "Template URL is structurally invalid or missing a valid hostname",
    urlEmbeddedCredentials: "Template URL must not embed credentials (user:pass@)",
    urlMissingPlaceholders: "Template URL is missing required {z}, {x}, {y} (or {-y} / {q}) placeholders",
    emptyTemplateInput: "Paste an Ovital JSON config or tile URL template first",
    invalidJson: "Failed to parse JSON; check that the pasted template is complete",
    noValidMapObject: "No valid tile source object was found in the pasted JSON",
  },
  ja: {
    headerInvalidLine: (line) => `${line} 行目のヘッダ形式が無効です（Key: Value 形式で入力してください）`,
    headerInvalidName: (key) => `HTTP ヘッダ名「${key}」は無効です`,
    headerBlocked: (key) => `転送制御ヘッダ「${key}」は上書きできません`,
    headerInvalidValue: (key) => `ヘッダ「${key}」の値が長すぎるか不正な文字を含んでいます`,
    headerTooMany: (max) => `カスタム HTTP ヘッダは最大 ${max} 件までです`,
    urlMustUseHttps: "テンプレート URL は https:// を使用してください（平文 http:// は拒否されます）",
    urlMustStartHttps: "テンプレート URL は https:// で始まる必要があります",
    urlUnsafeChars: "テンプレート URL に空白・制御文字・禁止記号（< > \" ' `）が含まれています",
    urlMalformedStructure: "テンプレート URL の形式が無効、またはホスト名が空です",
    urlEmbeddedCredentials: "テンプレート URL に認証情報（user:pass@）を埋め込むことはできません",
    urlMissingPlaceholders: "テンプレート URL に必須の {z}・{x}・{y}（または {-y} / {q}）プレースホルダがありません",
    emptyTemplateInput: "Ovital JSON またはタイル URL テンプレートを貼り付けてください",
    invalidJson: "JSON の解析に失敗しました。テンプレートが完全か確認してください",
    noValidMapObject: "JSON 内に有効なタイルソース設定が見つかりませんでした",
  },
};

export function parseCustomTileHeadersText(
  raw: string | null | undefined,
  locale?: Locale | string | null,
): CustomTileHeadersParseResult {
  const msg = OVITAL_MESSAGES[resolveOvitalLocale(locale)];
  const headers: Record<string, string> = {};
  const trimmedAll = (raw ?? "").trim();
  if (!trimmedAll) {
    return { headers, error: null };
  }
  const lines = trimmedAll.split(/\r?\n/);
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!.trim();
    if (!line || line.startsWith("#")) {
      continue;
    }
    const colonIdx = line.indexOf(":");
    if (colonIdx <= 0) {
      return {
        headers: {},
        error: msg.headerInvalidLine(i + 1),
      };
    }
    const key = line.slice(0, colonIdx).trim();
    const val = line.slice(colonIdx + 1).trim();
    if (!key || key.length > 64 || !/^[A-Za-z0-9!#$%&'*+.^_`|~-]+$/.test(key)) {
      return {
        headers: {},
        error: msg.headerInvalidName(key),
      };
    }
    if (BLOCKED_CUSTOM_HEADER_NAMES.has(key.toLowerCase())) {
      return {
        headers: {},
        error: msg.headerBlocked(key),
      };
    }
    if (val.length > 512 || /[\r\n\0]/.test(val)) {
      return {
        headers: {},
        error: msg.headerInvalidValue(key),
      };
    }
    const existingLowerKey = Object.keys(headers).find(
      (existing) => existing.toLowerCase() === key.toLowerCase(),
    );
    if (!existingLowerKey && Object.keys(headers).length >= MAX_CUSTOM_HEADERS) {
      return {
        headers: {},
        error: msg.headerTooMany(MAX_CUSTOM_HEADERS),
      };
    }
    if (existingLowerKey) {
      delete headers[existingLowerKey];
    }
    headers[key] = val;
  }
  return { headers, error: null };
}

export function formatCustomTileHeadersText(headers: Record<string, string>): string {
  return Object.entries(headers)
    .filter(([k, v]) => k.trim() && v.trim())
    .map(([k, v]) => `${k.trim()}: ${v.trim()}`)
    .join("\n");
}

const OVITAL_TOKEN_PATTERN = /\{\$(?:x|y|z|s|q|inv_y|tms_y|rev_y)\}/gi;

export interface OvitalUrlDetectionResult {
  detected: boolean;
  convertedUrl: string;
  tokensConverted: string[];
  coordSys: "auto" | "wgs84" | "gcj02";
  error: string | null;
}

function normalizeOvitalPlaceholders(
  rawUrl: string,
  locale?: Locale | string | null,
): {
  url: string;
  tokensConverted: string[];
  error?: string;
} {
  const msg = OVITAL_MESSAGES[resolveOvitalLocale(locale)];
  let out = rawUrl.trim();
  if (/^http:\/\//i.test(out)) {
    return {
      url: "",
      tokensConverted: [],
      error: msg.urlMustUseHttps,
    };
  }
  if (!/^https:\/\//i.test(out)) {
    return { url: "", tokensConverted: [], error: msg.urlMustStartHttps };
  }
  if (/[\s\x00-\x1f\x7f<>"'`]/.test(out)) {
    return { url: "", tokensConverted: [], error: msg.urlUnsafeChars };
  }
  const matchedTokens = Array.from(
    new Set((out.match(OVITAL_TOKEN_PATTERN) ?? []).map((token) => token.toLowerCase())),
  );
  out = out
    .replace(/\{\$x\}/gi, "{x}")
    .replace(/\{\$y\}/gi, "{y}")
    .replace(/\{\$z\}/gi, "{z}")
    .replace(/\{\$s\}/gi, "{s}")
    .replace(/\{\$q\}/gi, "{q}")
    .replace(/\{\$(?:inv_y|tms_y|rev_y)\}/gi, "{-y}");

  // Reject empty hostnames (`https:///...`) before URL parsing because WHATWG URL
  // normalizes triple-slash `https:///path` by treating the first path segment as host.
  if (/^https:\/\/\//i.test(out)) {
    return { url: "", tokensConverted: matchedTokens, error: msg.urlMalformedStructure };
  }

  const probeUrl = out.replace(/\{(?:-y|[xyzsq])\}/gi, "1");
  let parsedProbe: URL;
  try {
    parsedProbe = new URL(probeUrl);
  } catch {
    return { url: "", tokensConverted: matchedTokens, error: msg.urlMalformedStructure };
  }
  if (parsedProbe.protocol !== "https:") {
    return { url: "", tokensConverted: matchedTokens, error: msg.urlMustUseHttps };
  }
  if (parsedProbe.username || parsedProbe.password) {
    return { url: "", tokensConverted: matchedTokens, error: msg.urlEmbeddedCredentials };
  }
  if (!parsedProbe.hostname || !parsedProbe.hostname.includes(".") || /\s/.test(parsedProbe.hostname)) {
    return { url: "", tokensConverted: matchedTokens, error: msg.urlMalformedStructure };
  }

  const hasQuadKey = /\{q\}/i.test(out);
  const hasX = /\{x\}/i.test(out);
  const hasY = /\{-?y\}/i.test(out);
  const hasZ = /\{z\}/i.test(out);
  if (!hasQuadKey && (!hasX || !hasY || !hasZ)) {
    return {
      url: "",
      tokensConverted: matchedTokens,
      error: msg.urlMissingPlaceholders,
    };
  }
  return { url: out, tokensConverted: matchedTokens };
}

/**
 * Inspect a raw custom XYZ URL input for Ovi (奥维) `{$x}`/`{$y}`/`{$z}`/`{$s}`/`{$q}`/`{$inv_y}`/`{$tms_y}`
 * placeholders and produce a live conversion preview for 1-click application.
 */
export function detectAndConvertOvitalUrl(
  rawUrl: string | null | undefined,
  locale?: Locale | string | null,
): OvitalUrlDetectionResult {
  const text = (rawUrl ?? "").trim();
  if (!text || !OVITAL_TOKEN_PATTERN.test(text)) {
    OVITAL_TOKEN_PATTERN.lastIndex = 0;
    return {
      detected: false,
      convertedUrl: text,
      tokensConverted: [],
      coordSys: "auto",
      error: null,
    };
  }
  OVITAL_TOKEN_PATTERN.lastIndex = 0;
  const norm = normalizeOvitalPlaceholders(text, locale);
  return {
    detected: true,
    convertedUrl: norm.url,
    tokensConverted: norm.tokensConverted,
    coordSys: norm.url ? detectOvitalCoordSys({}, norm.url) : "auto",
    error: norm.error ?? null,
  };
}

function detectOvitalCoordSys(obj: Record<string, unknown>, url: string): "auto" | "wgs84" | "gcj02" {
  const rawCoord = String(
    obj.coord_type ?? obj.coordType ?? obj.crs ?? obj.projection ?? obj.datum ?? "",
  )
    .trim()
    .toLowerCase();
  if (rawCoord.includes("gcj") || rawCoord.includes("mars") || rawCoord.includes("amap") || rawCoord.includes("gaode")) {
    return "gcj02";
  }
  if (rawCoord.includes("wgs") || rawCoord.includes("4326") || rawCoord.includes("3857") || rawCoord.includes("4490") || rawCoord.includes("cgcs")) {
    return "wgs84";
  }
  const uLower = url.toLowerCase();
  if (uLower.includes("autonavi.com") || uLower.includes("amap.com")) {
    return "gcj02";
  }
  return "auto";
}

function extractFirstOvitalEntry(parsed: unknown): Record<string, unknown> | null {
  if (Array.isArray(parsed)) {
    for (const item of parsed) {
      if (item && typeof item === "object" && !Array.isArray(item)) {
        return item as Record<string, unknown>;
      }
    }
    return null;
  }
  if (parsed && typeof parsed === "object") {
    const obj = parsed as Record<string, unknown>;
    if (Array.isArray(obj.maps)) {
      return extractFirstOvitalEntry(obj.maps);
    }
    if (Array.isArray(obj.customMaps)) {
      return extractFirstOvitalEntry(obj.customMaps);
    }
    return obj;
  }
  return null;
}

export function parseOvitalTileTemplate(
  raw: string | null | undefined,
  locale?: Locale | string | null,
): OvitalTemplateParseResult {
  const msg = OVITAL_MESSAGES[resolveOvitalLocale(locale)];
  const text = (raw ?? "").trim();
  if (!text) {
    return { ok: false, error: msg.emptyTemplateInput };
  }

  if (text.startsWith("{") || text.startsWith("[")) {
    let parsedJson: unknown;
    try {
      parsedJson = JSON.parse(text);
    } catch {
      return { ok: false, error: msg.invalidJson };
    }
    const entry = extractFirstOvitalEntry(parsedJson);
    if (!entry) {
      return { ok: false, error: msg.noValidMapObject };
    }
    let rawUrl = "";
    for (const key of ["url", "custom_map_url", "customMapUrl", "tileUrl", "template", "uri"]) {
      const val = entry[key];
      if (typeof val === "string" && val.trim()) {
        rawUrl = val.trim();
        break;
      }
    }
    if (!rawUrl && typeof entry.host === "string" && typeof entry.path === "string") {
      const host = entry.host.trim().replace(/\/+$/, "");
      const path = entry.path.trim().replace(/^\/+/, "");
      rawUrl = /^https?:\/\//i.test(host) ? `${host}/${path}` : `https://${host}/${path}`;
    } else if (rawUrl && !/^https?:\/\//i.test(rawUrl)) {
      const hosts = Array.isArray(entry.hosts) ? entry.hosts : [];
      const firstHost = typeof entry.host === "string"
        ? entry.host.trim()
        : typeof hosts[0] === "string"
          ? hosts[0].trim()
          : "";
      if (firstHost) {
        const base = /^https?:\/\//i.test(firstHost) ? firstHost.replace(/\/+$/, "") : `https://${firstHost.replace(/\/+$/, "")}`;
        rawUrl = `${base}/${rawUrl.replace(/^\/+/, "")}`;
      }
    }
    const norm = normalizeOvitalPlaceholders(rawUrl, locale);
    if (norm.error) {
      return { ok: false, error: norm.error };
    }
    const hdrMap: Record<string, string> = {};
    const rawHeaderBag = entry.headers ?? entry.http_headers ?? entry.httpHeaders;
    if (rawHeaderBag && typeof rawHeaderBag === "object" && !Array.isArray(rawHeaderBag)) {
      for (const [k, v] of Object.entries(rawHeaderBag as Record<string, unknown>)) {
        if (typeof v === "string" && k.trim() && v.trim()) {
          hdrMap[k.trim()] = v.trim();
        }
      }
    }
    if (typeof entry.referer === "string" && entry.referer.trim() && !hdrMap.Referer && !hdrMap.referer) {
      hdrMap.Referer = entry.referer.trim();
    }
    const ua = entry.user_agent ?? entry.userAgent;
    if (typeof ua === "string" && ua.trim() && !hdrMap["User-Agent"] && !hdrMap["user-agent"]) {
      hdrMap["User-Agent"] = ua.trim();
    }
    const headersText = formatCustomTileHeadersText(hdrMap);
    const hdrCheck = parseCustomTileHeadersText(headersText, locale);
    if (hdrCheck.error) {
      return { ok: false, error: hdrCheck.error };
    }
    const maxZRaw = Number(entry.max_zoom ?? entry.maxZoom ?? entry.maxLevel);
    return {
      ok: true,
      urlTemplate: norm.url,
      coordSys: detectOvitalCoordSys(entry, norm.url),
      headersText,
      name: typeof entry.name === "string" ? entry.name.trim() || undefined : undefined,
      maxZoom: Number.isFinite(maxZRaw) && maxZRaw >= 1 && maxZRaw <= 22 ? Math.round(maxZRaw) : undefined,
    };
  }

  const norm = normalizeOvitalPlaceholders(text, locale);
  if (norm.error) {
    return { ok: false, error: norm.error };
  }
  return {
    ok: true,
    urlTemplate: norm.url,
    coordSys: detectOvitalCoordSys({}, norm.url),
    headersText: "",
  };
}
