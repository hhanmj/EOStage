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

export function parseCustomTileHeadersText(raw: string | null | undefined): CustomTileHeadersParseResult {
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
        error: `第 ${i + 1} 行请求头格式无效（应为 Key: Value）`,
      };
    }
    const key = line.slice(0, colonIdx).trim();
    const val = line.slice(colonIdx + 1).trim();
    if (!key || key.length > 64 || !/^[A-Za-z0-9!#$%&'*+.^_`|~-]+$/.test(key)) {
      return {
        headers: {},
        error: `请求头名称 “${key}” 无效`,
      };
    }
    if (BLOCKED_CUSTOM_HEADER_NAMES.has(key.toLowerCase())) {
      return {
        headers: {},
        error: `禁止覆盖传输控制头 “${key}”`,
      };
    }
    if (val.length > 512 || /[\r\n\0]/.test(val)) {
      return {
        headers: {},
        error: `请求头 “${key}” 的值过长或包含非法字符`,
      };
    }
    const existingLowerKey = Object.keys(headers).find(
      (existing) => existing.toLowerCase() === key.toLowerCase(),
    );
    if (!existingLowerKey && Object.keys(headers).length >= MAX_CUSTOM_HEADERS) {
      return {
        headers: {},
        error: `最多允许 ${MAX_CUSTOM_HEADERS} 项自定义请求头`,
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

function normalizeOvitalPlaceholders(rawUrl: string): {
  url: string;
  tokensConverted: string[];
  error?: string;
} {
  let out = rawUrl.trim();
  if (/^http:\/\//i.test(out)) {
    return {
      url: "",
      tokensConverted: [],
      error: "模板 URL 必须使用 https://（后端安全策略拒绝明文 http://）",
    };
  }
  if (!/^https:\/\//i.test(out)) {
    return { url: "", tokensConverted: [], error: "模板 URL 必须以 https:// 开头" };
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

  const hasQuadKey = /\{q\}/i.test(out);
  const hasX = /\{x\}/i.test(out);
  const hasY = /\{-?y\}/i.test(out);
  const hasZ = /\{z\}/i.test(out);
  if (!hasQuadKey && (!hasX || !hasY || !hasZ)) {
    return {
      url: "",
      tokensConverted: matchedTokens,
      error: "模板 URL 缺少必需的 {z}、{x}、{y}（或 {-y} / {q}）坐标占位符",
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
  const norm = normalizeOvitalPlaceholders(text);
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

export function parseOvitalTileTemplate(raw: string | null | undefined): OvitalTemplateParseResult {
  const text = (raw ?? "").trim();
  if (!text) {
    return { ok: false, error: "请先粘贴奥维自定义图源 JSON 或模板链接" };
  }

  if (text.startsWith("{") || text.startsWith("[")) {
    let parsedJson: unknown;
    try {
      parsedJson = JSON.parse(text);
    } catch {
      return { ok: false, error: "JSON 格式解析失败，请确认粘贴的模板内容完整" };
    }
    const entry = extractFirstOvitalEntry(parsedJson);
    if (!entry) {
      return { ok: false, error: "未在模板 JSON 中找到有效的图源配置对象" };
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
    const norm = normalizeOvitalPlaceholders(rawUrl);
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
    const hdrCheck = parseCustomTileHeadersText(headersText);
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

  const norm = normalizeOvitalPlaceholders(text);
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
