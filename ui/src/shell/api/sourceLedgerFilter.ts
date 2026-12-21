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

function normalizeUrlDedupKey(raw: string): string {
  const noFrag = (raw || "").split("#")[0]?.trim() ?? "";
  const qIdx = noFrag.indexOf("?");
  if (qIdx >= 0) {
    return `${noFrag.slice(0, qIdx).replace(/\/+$/, "")}${noFrag.slice(qIdx)}`;
  }
  return noFrag.replace(/\/+$/, "");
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
    const prev = idx > 0 ? lower[idx - 1] : " ";
    const next = end < lower.length ? lower[end] : " ";
    const leftOk = !/[a-z0-9-]/.test(prev);
    const rightOk = !/[a-z0-9.-]/.test(next);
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
 * - Surfaces ONLY sources actually read (`fetched === true`) or cited (`[S#]` / URL / domain) in `answerText`.
 * - Falls back to at most 3 top relevant non-content-farm sources ONLY when zero sources were read or cited.
 */
export function selectDisplayWebSources(
  sources: readonly AgentVerifiedWebSource[] | undefined,
  answerText: string
): AgentVerifiedWebSource[] {
  if (!sources || sources.length === 0) return [];

  const citedIds = extractCitedSourceIds(answerText);
  const annotated: AgentVerifiedWebSource[] = sources.map((src) => {
    const canonicalId = (src.source_id || "").trim().toUpperCase();
    const urlKey = normalizeUrlDedupKey(src.url);
    const urlMentioned =
      Boolean(src.url) &&
      (answerText.includes(src.url) || (urlKey.length > 0 && answerText.includes(urlKey)));
    const domainMentioned =
      !isLowSignalContentFarmDomain(src.url || src.domain) &&
      isDomainReferencedInText(answerText, src.domain || src.url);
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
