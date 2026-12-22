import type { AgentVerifiedWebSource } from "./agentStreamLogic.ts";

export type WebDomainQuality =
  | "low_signal_spam"
  | "demoted_aggregator"
  | "standard"
  | "authoritative";

export const SOURCE_LEDGER_FALLBACK_MAX = 3;

const LOW_SIGNAL_SUFFIXES: ReadonlyArray<ReadonlyArray<string>> = [
  ["wenku", "baidu", "com"],
  ["jingyan", "baidu", "com"],
  ["zhidao", "baidu", "com"],
  ["baijiahao", "baidu", "com"],
  ["tieba", "baidu", "com"],
  ["360doc", "com"],
  ["docin", "com"],
  ["doc88", "com"],
  ["renrendoc", "com"],
  ["book118", "com"],
  ["download", "csdn", "net"],
  ["sohu", "com"],
  ["163", "com"],
  ["toutiao", "com"],
];

const DEMOTED_AGGREGATOR_SUFFIXES: ReadonlyArray<ReadonlyArray<string>> = [
  ["csdn", "net"],
  ["baike", "baidu", "com"],
  ["jb51", "net"],
  ["51cto", "com"],
];

const AUTHORITATIVE_SUFFIXES: ReadonlyArray<ReadonlyArray<string>> = [
  ["copernicus", "eu"],
  ["copernicus", "org"],
  ["earthengine", "google", "com"],
  ["developers", "google", "com"],
  ["planetarycomputer", "microsoft", "com"],
  ["arxiv", "org"],
  ["doi", "org"],
  ["nature", "com"],
  ["science", "org"],
  ["sciencedirect", "com"],
  ["springer", "com"],
  ["wiley", "com"],
  ["ieee", "org"],
  ["mdpi", "com"],
  ["agu", "org"],
  ["readthedocs", "io"],
  ["readthedocs", "org"],
  ["docs", "rs"],
  ["crates", "io"],
  ["github", "com"],
  ["github", "io"],
  ["gitlab", "com"],
  ["gdal", "org"],
  ["osgeo", "org"],
  ["qgis", "org"],
  ["proj", "org"],
  ["geopandas", "org"],
  ["xarray", "dev"],
  ["scipy", "org"],
  ["numpy", "org"],
  ["stacspec", "org"],
  ["stacindex", "org"],
];

const DOMAIN_TIER_SCORE: Record<WebDomainQuality, number> = {
  low_signal_spam: 0,
  demoted_aggregator: 1,
  standard: 2,
  authoritative: 3,
};

function labelsEndWith(labels: readonly string[], suffix: readonly string[]): boolean {
  if (labels.length < suffix.length) return false;
  const offset = labels.length - suffix.length;
  for (let i = 0; i < suffix.length; i++) {
    if (labels[offset + i] !== suffix[i]) return false;
  }
  return true;
}

function extractCleanHost(domainOrUrl: string): string {
  const trimmed = (domainOrUrl || "").trim().toLowerCase();
  if (!trimmed) return "";
  const schemeIdx = trimmed.indexOf("://");
  const withoutScheme = schemeIdx >= 0 ? trimmed.slice(schemeIdx + 3) : trimmed;
  const slashIdx = withoutScheme.search(/[/?#]/);
  const authority = slashIdx >= 0 ? withoutScheme.slice(0, slashIdx) : withoutScheme;
  return authority
    .split(":")[0]
    .replace(/\.+$/, "")
    .replace(/^www\./, "");
}

export function classifyWebDomainQuality(domainOrUrl: string): WebDomainQuality {
  const host = extractCleanHost(domainOrUrl);
  if (!host) return "standard";
  const labels = host.split(".").filter(Boolean);
  if (labels.length < 2) return "standard";

  if (LOW_SIGNAL_SUFFIXES.some((pat) => labelsEndWith(labels, pat))) {
    return "low_signal_spam";
  }
  if (DEMOTED_AGGREGATOR_SUFFIXES.some((pat) => labelsEndWith(labels, pat))) {
    return "demoted_aggregator";
  }

  const last = labels[labels.length - 1] ?? "";
  const secondLast = labels[labels.length - 2] ?? "";
  if (
    last === "gov" ||
    last === "edu" ||
    last === "int" ||
    secondLast === "gov" ||
    secondLast === "edu" ||
    secondLast === "ac"
  ) {
    return "authoritative";
  }

  if (AUTHORITATIVE_SUFFIXES.some((pat) => labelsEndWith(labels, pat))) {
    return "authoritative";
  }
  return "standard";
}

export function isLowSignalContentFarmDomain(domainOrUrl: string): boolean {
  return classifyWebDomainQuality(domainOrUrl) === "low_signal_spam";
}

function parseSNum(token: string): number | null {
  const m = /^#?[Ss](\d{1,3})$/.exec(token.trim());
  if (!m) return null;
  const n = Number.parseInt(m[1], 10);
  return Number.isFinite(n) && n >= 1 ? n : null;
}

function parseSOrBareNum(token: string): number | null {
  const sNum = parseSNum(token);
  if (sNum !== null) return sNum;
  const m = /^(\d{1,3})$/.exec(token.trim());
  if (!m) return null;
  const n = Number.parseInt(m[1], 10);
  return Number.isFinite(n) && n >= 1 ? n : null;
}

/**
 * Extracts canonical `S<n>` source IDs from `[S1]`, `[S1, S7]`, `[S1、S7]`, `[S2-S4]`.
 */
export function extractCitedSourceIds(answerText: string): Set<string> {
  const out = new Set<string>();
  if (!answerText) return out;
  const bracketRe = /\[([^\][\r\n]{1,64})\]/g;
  let match: RegExpExecArray | null;
  while ((match = bracketRe.exec(answerText)) !== null) {
    const group = match[1].trim();
    const parts = group.split(/[\s,，、;；/]+/).filter(Boolean);
    for (const part of parts) {
      const rangeParts = part.split(/[-~–]/);
      if (rangeParts.length === 2) {
        const a = parseSNum(rangeParts[0]);
        const b = parseSOrBareNum(rangeParts[1]);
        if (a !== null && b !== null && b >= a && b - a <= 16) {
          for (let n = a; n <= b; n++) {
            out.add(`S${n}`);
          }
        }
      } else {
        const n = parseSNum(part);
        if (n !== null) {
          out.add(`S${n}`);
        }
      }
    }
  }
  return out;
}

const UTF8_ENCODER = new TextEncoder();
const UTF8_DECODER = new TextDecoder("utf-8", { fatal: false });
const SCHEME_SEP = [":", "/", "/"].join("");

function isUnreservedUriByte(b: number): boolean {
  return (
    (b >= 0x41 && b <= 0x5a) ||
    (b >= 0x61 && b <= 0x7a) ||
    (b >= 0x30 && b <= 0x39) ||
    b === 0x2d ||
    b === 0x2e ||
    b === 0x5f ||
    b === 0x7e
  );
}

function hexValue(byte: number): number {
  if (byte >= 0x30 && byte <= 0x39) return byte - 0x30;
  if (byte >= 0x41 && byte <= 0x46) return byte - 0x41 + 10;
  if (byte >= 0x61 && byte <= 0x66) return byte - 0x61 + 10;
  return -1;
}

function byteToPercentHex(b: number): string {
  return `%${b.toString(16).toUpperCase().padStart(2, "0")}`;
}

function normalizePercentEncoding(input: string): string {
  const bytes = UTF8_ENCODER.encode(input);
  let out = "";
  let i = 0;
  while (i < bytes.length) {
    const b = bytes[i]!;
    if (b === 0x25 && i + 2 < bytes.length) {
      const h1 = hexValue(bytes[i + 1]!);
      const h2 = hexValue(bytes[i + 2]!);
      if (h1 >= 0 && h2 >= 0) {
        const val = (h1 << 4) | h2;
        out += isUnreservedUriByte(val) ? String.fromCharCode(val) : byteToPercentHex(val);
        i += 3;
        continue;
      }
    }
    if (b === 0x25 || b <= 0x20 || b >= 0x7f) {
      out += byteToPercentHex(b);
    } else {
      out += String.fromCharCode(b);
    }
    i += 1;
  }
  return out;
}

function decodePercentBytesLossy(input: string): string {
  const raw = UTF8_ENCODER.encode(input);
  const out: number[] = [];
  let i = 0;
  while (i < raw.length) {
    if (raw[i] === 0x25 && i + 2 < raw.length) {
      const h1 = hexValue(raw[i + 1]!);
      const h2 = hexValue(raw[i + 2]!);
      if (h1 >= 0 && h2 >= 0) {
        out.push((h1 << 4) | h2);
        i += 3;
        continue;
      }
    }
    out.push(raw[i]!);
    i += 1;
  }
  return UTF8_DECODER.decode(new Uint8Array(out));
}

const BENIGN_TRACKING_QUERY_PARAMS = new Set<string>([
  "utm_source",
  "utm_medium",
  "utm_campaign",
  "utm_term",
  "utm_content",
  "utm_id",
  "utm_cid",
  "utm_name",
  "utm_reader",
  "utm_referrer",
  "fbclid",
  "gclid",
  "msclkid",
  "mc_cid",
  "mc_eid",
]);

function isBenignTrackingQueryParam(rawKey: string): boolean {
  const lower = decodePercentBytesLossy(rawKey).trim().toLowerCase();
  return BENIGN_TRACKING_QUERY_PARAMS.has(lower);
}

function normalizeQueryString(query: string): string {
  const kept: string[] = [];
  for (const pair of query.split("&")) {
    if (!pair) continue;
    const eqIdx = pair.indexOf("=");
    if (eqIdx >= 0) {
      const key = pair.slice(0, eqIdx);
      const val = pair.slice(eqIdx + 1);
      if (isBenignTrackingQueryParam(key)) continue;
      kept.push(`${normalizePercentEncoding(key)}=${normalizePercentEncoding(val)}`);
    } else {
      if (isBenignTrackingQueryParam(pair)) continue;
      kept.push(normalizePercentEncoding(pair));
    }
  }
  return kept.join("&");
}

function normalizeUrlAuthorityAndPath(noFrag: string): string {
  const trimmed = noFrag.trim();
  const schemeIdx = trimmed.indexOf(SCHEME_SEP);
  if (schemeIdx < 0) {
    return normalizePercentEncoding(trimmed.replace(/\/+$/, ""));
  }
  const scheme = trimmed.slice(0, schemeIdx).toLowerCase();
  const afterScheme = trimmed.slice(schemeIdx + 3);
  const slashOrQ = afterScheme.search(/[/?]/);
  const rawAuth = (slashOrQ >= 0 ? afterScheme.slice(0, slashOrQ) : afterScheme).toLowerCase();
  let authority = rawAuth;
  if (scheme === "http" && authority.endsWith(":80")) {
    authority = authority.slice(0, -3);
  } else if (scheme === "https" && authority.endsWith(":443")) {
    authority = authority.slice(0, -4);
  }
  const cleanAuth = authority.replace(/\.+$/, "");
  const tail = slashOrQ >= 0 ? afterScheme.slice(slashOrQ) : "";
  const qIdx = tail.indexOf("?");
  if (qIdx >= 0) {
    const normPath = normalizePercentEncoding(tail.slice(0, qIdx).replace(/\/+$/, ""));
    const normQuery = normalizeQueryString(tail.slice(qIdx + 1));
    return normQuery
      ? `${scheme}${SCHEME_SEP}${cleanAuth}${normPath}?${normQuery}`
      : `${scheme}${SCHEME_SEP}${cleanAuth}${normPath}`;
  }
  const normPath = normalizePercentEncoding(tail.replace(/\/+$/, ""));
  return `${scheme}${SCHEME_SEP}${cleanAuth}${normPath}`;
}

function normalizeUrlCitationKey(raw: string): string {
  const noFrag = (raw || "").split("#")[0]?.trim() ?? "";
  if (!noFrag) return "";
  return normalizeUrlAuthorityAndPath(noFrag);
}

const URL_STOP_CODE_POINTS = new Set<number>([
  0x5b, // [
  0x5d, // ]
  0x3c, // <
  0x3e, // >
  0x7b, // {
  0x7d, // }
  0x22, // "
  0x27, // '
  0x60, // `
  0x5c, // \
  0x7c, // |
  0x5e, // ^
  0x00ab, // «
  0x00bb, // »
  0x2013, // –
  0x2014, // —
  0x2018, // ‘
  0x2019, // ’
  0x201c, // “
  0x201d, // ”
  0x2026, // …
  0x3000, // 　
  0x3001, // 、
  0x3002, // 。
  0xff01, // ！
  0xff02, // ＂
  0xff07, // ＇
  0xff08, // （
  0xff09, // ）
  0xff0c, // ，
  0xff0e, // ．
  0xff1a, // ：
  0xff1b, // ；
  0xff1c, // ＜
  0xff1e, // ＞
  0xff1f, // ？
  0xff3b, // ［
  0xff3d, // ］
  0xff5b, // ｛
  0xff5d, // ｝
  0xff5f, // ｟
  0xff60, // ｠
  0xff61, // ｡
  0xff62, // ｢
  0xff63, // ｣
  0xff64, // ､
]);

function isControlOrWhitespaceCodePoint(cp: number): boolean {
  if (cp <= 0x20 || (cp >= 0x7f && cp <= 0x9f)) return true;
  return /\s/u.test(String.fromCodePoint(cp));
}

function isUrlStopCodePoint(cp: number): boolean {
  if (URL_STOP_CODE_POINTS.has(cp)) return true;
  if (
    (cp >= 0x3008 && cp <= 0x3011) ||
    (cp >= 0x3014 && cp <= 0x301b) ||
    (cp >= 0xfe30 && cp <= 0xfe6b)
  ) {
    return true;
  }
  return isControlOrWhitespaceCodePoint(cp);
}

function httpSchemePrefixLength(slice: string): number {
  const lower = slice.slice(0, 8).toLowerCase();
  const httpsPrefix = ["https", SCHEME_SEP].join("");
  const httpPrefix = ["http", SCHEME_SEP].join("");
  if (lower.startsWith(httpsPrefix)) return 8;
  if (lower.startsWith(httpPrefix)) return 7;
  return 0;
}

function scanHttpUrlAt(text: string, start: number): { end: number; url: string } | null {
  const schemeLen = httpSchemePrefixLength(text.slice(start));
  if (schemeLen === 0) return null;
  if (start > 0 && /[a-z0-9]/i.test(text[start - 1] ?? "")) {
    return null;
  }
  let rawEnd = text.length;
  const openParenPositions: number[] = [];
  for (let i = start; i < text.length; ) {
    const cp = text.codePointAt(i)!;
    if (cp === 0x28) {
      openParenPositions.push(i);
      i += 1;
      continue;
    }
    if (cp === 0x29) {
      if (openParenPositions.length === 0) {
        rawEnd = i;
        break;
      }
      openParenPositions.pop();
      i += 1;
      continue;
    }
    if (isUrlStopCodePoint(cp)) {
      rawEnd = i;
      break;
    }
    i += cp > 0xffff ? 2 : 1;
  }
  if (openParenPositions.length > 0) {
    rawEnd = openParenPositions[0]!;
  }
  const candidate = text.slice(start, rawEnd).replace(/[.,;:!?]+$/, "");
  if (candidate.length <= schemeLen) return null;
  return { end: start + candidate.length, url: candidate };
}

function scanMarkdownHttpLinkDestination(
  text: string,
  openParenPos: number
): { closeParen: number; url: string } | null {
  if (openParenPos >= text.length || text[openParenPos] !== "(") {
    return null;
  }
  let pos = openParenPos + 1;
  while (pos < text.length && (text[pos] === " " || text[pos] === "\t")) {
    pos += 1;
  }

  let targetUrl = "";
  let afterDest = pos;
  if (text[pos] === "<") {
    const urlStart = pos + 1;
    const schemeLen = httpSchemePrefixLength(text.slice(urlStart));
    if (schemeLen === 0) return null;
    let closeAngle = -1;
    for (let i = urlStart; i < text.length; ) {
      const cp = text.codePointAt(i)!;
      if (cp === 0x3e) {
        closeAngle = i;
        break;
      }
      if (cp === 0x3c || isControlOrWhitespaceCodePoint(cp)) {
        return null;
      }
      i += cp > 0xffff ? 2 : 1;
    }
    if (closeAngle < 0) return null;
    targetUrl = text.slice(urlStart, closeAngle);
    if (targetUrl.length <= schemeLen) return null;
    afterDest = closeAngle + 1;
  } else {
    const urlStart = pos;
    const schemeLen = httpSchemePrefixLength(text.slice(urlStart));
    if (schemeLen === 0) return null;
    let urlEnd = -1;
    let parenDepth = 0;
    for (let i = urlStart; i < text.length; ) {
      const cp = text.codePointAt(i)!;
      if (cp === 0x28) {
        parenDepth += 1;
        i += 1;
        continue;
      }
      if (cp === 0x29) {
        if (parenDepth === 0) {
          urlEnd = i;
          break;
        }
        parenDepth -= 1;
        i += 1;
        continue;
      }
      if (cp === 0x3c || cp === 0x3e || isControlOrWhitespaceCodePoint(cp)) {
        urlEnd = i;
        break;
      }
      i += cp > 0xffff ? 2 : 1;
    }
    if (urlEnd < 0 || parenDepth !== 0) return null;
    targetUrl = text.slice(urlStart, urlEnd);
    if (targetUrl.length <= schemeLen) return null;
    afterDest = urlEnd;
  }

  let p = afterDest;
  while (p < text.length && (text[p] === " " || text[p] === "\t")) {
    p += 1;
  }
  if (p < text.length && text[p] === ")") {
    return { closeParen: p, url: targetUrl };
  }
  if (p > afterDest && p < text.length) {
    const openTitle = text[p];
    if (openTitle === '"' || openTitle === "'" || openTitle === "(") {
      const closeTitle = openTitle === "(" ? ")" : openTitle;
      let afterTitle = -1;
      let escaped = false;
      for (let t = p + 1; t < text.length; t++) {
        const ch = text[t]!;
        if (ch === "\r" || ch === "\n") return null;
        if (escaped) {
          escaped = false;
          continue;
        }
        if (ch === "\\") {
          escaped = true;
          continue;
        }
        if (openTitle === "(" && ch === "(") return null;
        if (ch === closeTitle) {
          afterTitle = t + 1;
          break;
        }
      }
      if (afterTitle < 0) return null;
      let q = afterTitle;
      while (q < text.length && (text[q] === " " || text[q] === "\t")) {
        q += 1;
      }
      if (q < text.length && text[q] === ")") {
        return { closeParen: q, url: targetUrl };
      }
    }
  }
  return null;
}

function stripUrlsFromSegment(segment: string, citedUrlKeys: Set<string>): string {
  let out = "";
  let cursor = 0;
  while (cursor < segment.length) {
    const scanned = scanHttpUrlAt(segment, cursor);
    if (scanned) {
      const key = normalizeUrlCitationKey(scanned.url);
      if (key) {
        citedUrlKeys.add(key);
      }
      out += " ";
      cursor = scanned.end;
      continue;
    }
    out += segment[cursor];
    cursor += 1;
  }
  return out;
}

function extractCitedUrlsAndStripText(answerText: string): {
  citedUrlKeys: Set<string>;
  textWithoutUrls: string;
} {
  const citedUrlKeys = new Set<string>();
  if (!answerText) {
    return { citedUrlKeys, textWithoutUrls: "" };
  }

  let stage = "";
  let i = 0;
  while (i < answerText.length) {
    if (answerText[i] === "[") {
      const closeBracket = answerText.indexOf("]", i + 1);
      if (closeBracket > i && !answerText.slice(i + 1, closeBracket).includes("[")) {
        const mdDest = scanMarkdownHttpLinkDestination(answerText, closeBracket + 1);
        if (mdDest) {
          const label = answerText.slice(i + 1, closeBracket);
          const key = normalizeUrlCitationKey(mdDest.url);
          if (key) {
            citedUrlKeys.add(key);
          }
          const cleanedLabel = stripUrlsFromSegment(label, citedUrlKeys);
          const targetHost = extractCleanHost(mdDest.url);
          if (targetHost && isDomainReferencedInText(cleanedLabel, targetHost)) {
            stage += " ";
          } else {
            stage += ` ${cleanedLabel} `;
          }
          i = mdDest.closeParen + 1;
          continue;
        }
      }
    }
    stage += answerText[i];
    i += 1;
  }

  const textWithoutUrls = stripUrlsFromSegment(stage, citedUrlKeys);
  return { citedUrlKeys, textWithoutUrls };
}

function isDomainReferencedInText(answerText: string, domain: string): boolean {
  const cleanDomain = extractCleanHost(domain);
  if (cleanDomain.length < 6 || !cleanDomain.includes(".")) return false;
  const lower = answerText.toLowerCase();
  let start = 0;
  while (start < lower.length) {
    const idx = lower.indexOf(cleanDomain, start);
    if (idx < 0) return false;
    const end = idx + cleanDomain.length;
    let leftOk = false;
    if (idx === 0) {
      leftOk = true;
    } else if (idx >= 4 && lower.slice(idx - 4, idx) === "www.") {
      const beforeWwwIdx = idx - 4;
      leftOk =
        beforeWwwIdx === 0 ||
        (!lower.slice(0, beforeWwwIdx).endsWith(SCHEME_SEP) &&
          !/[a-z0-9.@-]/.test(lower[beforeWwwIdx - 1]!));
    } else {
      const prev = lower[idx - 1]!;
      leftOk = !lower.slice(0, idx).endsWith(SCHEME_SEP) && !/[a-z0-9.@-]/.test(prev);
    }
    const rightOk =
      end >= lower.length
        ? true
        : lower[end] === "."
          ? end + 1 >= lower.length || !/[a-z0-9-]/.test(lower[end + 1]!)
          : !/[a-z0-9-]/.test(lower[end]!);
    if (leftOk && rightOk) return true;
    start = end;
  }
  return false;
}

function extractRelevanceTokens(text: string): Set<string> {
  const out = new Set<string>();
  if (!text) return out;
  const stopWords = new Set([
    "the",
    "and",
    "for",
    "with",
    "from",
    "that",
    "this",
    "are",
    "was",
    "http",
    "https",
    "www",
    "com",
    "org",
    "net",
  ]);
  const asciiMatches = text.toLowerCase().match(/[a-z0-9_-]{3,}/g) ?? [];
  for (const w of asciiMatches) {
    if (!stopWords.has(w)) out.add(w);
  }
  const cjkRuns = text.match(/[\u4e00-\u9fff]{2,}/g) ?? [];
  for (const run of cjkRuns) {
    for (let i = 0; i + 1 < run.length; i++) {
      out.add(run.slice(i, i + 2));
    }
  }
  return out;
}

/**
 * Filters raw `SourceLedger` entries for clean presentation in `AgentConclusionCard`:
 * - Surfaces ONLY sources actually read (`fetched === true`) or cited (`[S#]` / exact URL / bare domain) in `answerText`.
 * - Falls back to at most 3 top relevant non-content-farm sources ONLY when zero sources were read or cited.
 */
export function selectDisplayWebSources(
  sources: readonly AgentVerifiedWebSource[] | undefined,
  answerText: string
): AgentVerifiedWebSource[] {
  if (!sources || sources.length === 0) return [];

  const citedIds = extractCitedSourceIds(answerText);
  const { citedUrlKeys, textWithoutUrls } = extractCitedUrlsAndStripText(answerText);

  const annotated: AgentVerifiedWebSource[] = sources.map((src) => {
    const canonicalId = (src.source_id || "").trim().toUpperCase();
    const urlKey = normalizeUrlCitationKey(src.url);
    const urlMentioned = urlKey.length > 0 && citedUrlKeys.has(urlKey);
    const domainMentioned =
      !isLowSignalContentFarmDomain(src.url || src.domain) &&
      isDomainReferencedInText(textWithoutUrls, src.domain || src.url);
    const isCited = Boolean(src.cited) || citedIds.has(canonicalId) || urlMentioned || domainMentioned;
    return isCited === Boolean(src.cited) ? src : { ...src, cited: isCited };
  });

  const readOrCited = annotated.filter((src) => Boolean(src.cited) || Boolean(src.fetched));
  if (readOrCited.length > 0) {
    return [...readOrCited].sort((a, b) => {
      const citeDiff = Number(Boolean(b.cited)) - Number(Boolean(a.cited));
      if (citeDiff !== 0) return citeDiff;
      return Number(Boolean(b.fetched)) - Number(Boolean(a.fetched));
    });
  }

  if (!answerText || answerText.trim().length === 0) {
    return [];
  }

  const answerTokens = extractRelevanceTokens(answerText);
  let candidates = annotated
    .map((src, idx) => {
      const quality = classifyWebDomainQuality(src.url || src.domain);
      const srcTokens = extractRelevanceTokens(`${src.title || ""} ${src.domain || ""}`);
      let overlap = 0;
      for (const tok of srcTokens) {
        if (answerTokens.has(tok)) overlap += 1;
      }
      return { src, idx, quality, score: DOMAIN_TIER_SCORE[quality], overlap };
    })
    .filter((c) => c.quality !== "low_signal_spam");

  if (candidates.length === 0) return [];

  if (candidates.some((c) => c.overlap > 0)) {
    candidates = candidates.filter((c) => c.overlap > 0);
  }
  if (candidates.some((c) => c.quality === "authoritative" || c.quality === "standard")) {
    candidates = candidates.filter((c) => c.quality !== "demoted_aggregator");
  }

  candidates.sort((a, b) => {
    if (b.score !== a.score) return b.score - a.score;
    if (b.overlap !== a.overlap) return b.overlap - a.overlap;
    return a.idx - b.idx;
  });

  return candidates
    .slice(0, SOURCE_LEDGER_FALLBACK_MAX)
    .sort((a, b) => a.idx - b.idx)
    .map((c) => c.src);
}
