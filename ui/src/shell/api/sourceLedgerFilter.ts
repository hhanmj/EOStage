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

function normalizeUrlAuthorityAndPath(noFrag: string): string {
  const trimmed = noFrag.trim();
  const schemeSep = [":", "/", "/"].join("");
  const schemeIdx = trimmed.indexOf(schemeSep);
  if (schemeIdx < 0) {
    return trimmed.replace(/\/+$/, "");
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
    return `${scheme}${schemeSep}${cleanAuth}${tail.slice(0, qIdx).replace(/\/+$/, "")}${tail.slice(qIdx)}`;
  }
  return `${scheme}${schemeSep}${cleanAuth}${tail.replace(/\/+$/, "")}`;
}

function normalizeUrlDedupKey(raw: string): string {
  const noFrag = (raw || "").split("#")[0]?.trim() ?? "";
  if (!noFrag) return "";
  return normalizeUrlAuthorityAndPath(noFrag);
}

function normalizeUrlQuerylessKey(raw: string): string {
  const noFrag = (raw || "").split("#")[0]?.trim() ?? "";
  const noQuery = noFrag.split("?")[0]?.trim() ?? "";
  if (!noQuery) return "";
  return normalizeUrlAuthorityAndPath(noQuery);
}

function isUrlStopChar(ch: string): boolean {
  const code = ch.charCodeAt(0);
  if (code <= 0x20 || code === 0x7f) return true;
  if (
    ch === "<" ||
    ch === ">" ||
    ch === '"' ||
    ch === "'" ||
    ch === "`" ||
    ch === "[" ||
    ch === "]"
  ) {
    return true;
  }
  if (
    (code >= 0x3000 && code <= 0x303f) ||
    (code >= 0x3040 && code <= 0x30ff) ||
    (code >= 0x4e00 && code <= 0x9fff) ||
    (code >= 0xff00 && code <= 0xffef) ||
    code === 0x2014 ||
    code === 0x2026 ||
    code === 0x201c ||
    code === 0x201d ||
    code === 0x2018 ||
    code === 0x2019
  ) {
    return true;
  }
  return false;
}

function httpSchemePrefixLength(slice: string): number {
  const lower = slice.slice(0, 8).toLowerCase();
  const httpsPrefix = ["https", "://"].join("");
  const httpPrefix = ["http", "://"].join("");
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
  let openParens = 0;
  let rawEnd = text.length;
  for (let i = start; i < text.length; i++) {
    const ch = text[i]!;
    if (isUrlStopChar(ch)) {
      rawEnd = i;
      break;
    }
    if (ch === "(") {
      openParens += 1;
    } else if (ch === ")") {
      if (openParens > 0) {
        openParens -= 1;
      } else {
        rawEnd = i;
        break;
      }
    }
  }
  let candidate = text.slice(start, rawEnd).replace(/[.,;:!?]+$/, "");
  if (candidate.length <= schemeLen) return null;
  return { end: start + candidate.length, url: candidate };
}

function stripUrlsFromSegment(
  segment: string,
  citedUrlKeys: Set<string>,
  citedQuerylessKeys: Set<string>
): string {
  let out = "";
  let cursor = 0;
  while (cursor < segment.length) {
    const scanned = scanHttpUrlAt(segment, cursor);
    if (scanned) {
      const key = normalizeUrlDedupKey(scanned.url);
      if (key) {
        citedUrlKeys.add(key);
        if (!scanned.url.split("#")[0]?.includes("?")) {
          citedQuerylessKeys.add(key);
        }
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
  citedQuerylessKeys: Set<string>;
  textWithoutUrls: string;
} {
  const citedUrlKeys = new Set<string>();
  const citedQuerylessKeys = new Set<string>();
  if (!answerText) {
    return { citedUrlKeys, citedQuerylessKeys, textWithoutUrls: "" };
  }

  let stage = "";
  let i = 0;
  while (i < answerText.length) {
    if (answerText[i] === "[") {
      const closeBracket = answerText.indexOf("]", i + 1);
      if (
        closeBracket > i &&
        closeBracket + 1 < answerText.length &&
        answerText[closeBracket + 1] === "(" &&
        !answerText.slice(i + 1, closeBracket).includes("[")
      ) {
        const label = answerText.slice(i + 1, closeBracket);
        let urlPos = closeBracket + 2;
        while (urlPos < answerText.length && /\s/.test(answerText[urlPos] ?? "")) {
          urlPos += 1;
        }
        const angleWrapped = answerText[urlPos] === "<";
        if (angleWrapped) urlPos += 1;
        const scanned = scanHttpUrlAt(answerText, urlPos);
        if (scanned) {
          let afterUrl = scanned.end;
          if (angleWrapped && answerText[afterUrl] === ">") {
            afterUrl += 1;
          }
          let closeParen = -1;
          let quote: string | null = null;
          for (let p = afterUrl; p < answerText.length; p++) {
            const ch = answerText[p]!;
            if (ch === "\r" || ch === "\n") break;
            if (quote) {
              if (ch === quote) quote = null;
            } else if (ch === '"' || ch === "'") {
              quote = ch;
            } else if (ch === ")") {
              closeParen = p;
              break;
            }
          }
          if (closeParen >= 0) {
            const key = normalizeUrlDedupKey(scanned.url);
            if (key) {
              citedUrlKeys.add(key);
              if (!scanned.url.split("#")[0]?.includes("?")) {
                citedQuerylessKeys.add(key);
              }
            }
            const cleanedLabel = stripUrlsFromSegment(label, citedUrlKeys, citedQuerylessKeys);
            const targetHost = extractCleanHost(scanned.url);
            if (targetHost && isDomainReferencedInText(cleanedLabel, targetHost)) {
              stage += " ";
            } else {
              stage += ` ${cleanedLabel} `;
            }
            i = closeParen + 1;
            continue;
          }
        }
      }
    }
    stage += answerText[i];
    i += 1;
  }

  const textWithoutUrls = stripUrlsFromSegment(stage, citedUrlKeys, citedQuerylessKeys);
  return { citedUrlKeys, citedQuerylessKeys, textWithoutUrls };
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
      const beforeWww = idx > 4 ? lower[idx - 5]! : " ";
      leftOk = !/[a-z0-9.@-]/.test(beforeWww);
    } else {
      const prev = lower[idx - 1]!;
      leftOk = !/[a-z0-9.@-]/.test(prev);
    }
    let rightOk =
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
  const { citedUrlKeys, citedQuerylessKeys, textWithoutUrls } =
    extractCitedUrlsAndStripText(answerText);
  const baseUrlCounts = new Map<string, number>();
  for (const src of sources) {
    const baseKey = normalizeUrlQuerylessKey(src.url);
    if (baseKey) {
      baseUrlCounts.set(baseKey, (baseUrlCounts.get(baseKey) ?? 0) + 1);
    }
  }

  const annotated: AgentVerifiedWebSource[] = sources.map((src) => {
    const canonicalId = (src.source_id || "").trim().toUpperCase();
    const urlKey = normalizeUrlDedupKey(src.url);
    const baseKey = normalizeUrlQuerylessKey(src.url);
    const urlMentioned =
      urlKey.length > 0 &&
      (citedUrlKeys.has(urlKey) ||
        (baseKey.length > 0 &&
          baseKey !== urlKey &&
          baseUrlCounts.get(baseKey) === 1 &&
          citedQuerylessKeys.has(baseKey)));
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
