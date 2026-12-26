/**
 * remoteSensingSynonyms.ts
 * Curated trilingual (zh-CN / en / ja) remote sensing synonym index
 * for GlobalCommandPalette and catalog search.
 */

export interface RemoteSensingSynonymGroup {
  id: string;
  terms: readonly string[];
}

export const REMOTE_SENSING_SYNONYM_GROUPS: readonly RemoteSensingSynonymGroup[] = [
  {
    id: "elevation_dem",
    terms: [
      "高程",
      "地形",
      "数字高程",
      "dem",
      "dsm",
      "dtm",
      "elevation",
      "topography",
      "terrain",
      "cop30",
      "cop90",
      "srtm",
      "aw3d30",
      "fabdem",
      "nasadem",
      "標高",
      "数値標高",
    ],
  },
  {
    id: "deformation_insar",
    terms: [
      "形变",
      "沉降",
      "干涉",
      "地表位移",
      "滑坡",
      "insar",
      "deformation",
      "subsidence",
      "displacement",
      "interferogram",
      "coherence",
      "opera",
      "licsar",
      "aria",
      "変動",
      "地盤沈下",
      "干渉",
    ],
  },
  {
    id: "hydrology_water",
    terms: [
      "水位",
      "地表水",
      "水文",
      "湖泊",
      "河流",
      "水深",
      "swot",
      "hydrology",
      "water level",
      "surface water",
      "gsw",
      "bathymetry",
      "gebco",
      "etopo",
      "河川",
      "湖沼",
    ],
  },
  {
    id: "vegetation_optical",
    terms: [
      "植被",
      "光学",
      "多光谱",
      "高光谱",
      "反射率",
      "ndvi",
      "vegetation",
      "optical",
      "multispectral",
      "hyperspectral",
      "sentinel-2",
      "landsat",
      "hls",
      "modis",
      "emit",
      "植生",
      "マルチスペクトル",
    ],
  },
  {
    id: "precise_orbit",
    terms: [
      "精轨",
      "精密轨道",
      "轨道",
      "历书",
      "poeorb",
      "resorb",
      "orbit",
      "ephemeris",
      "pod",
      "精密軌道",
      "軌道",
    ],
  },
  {
    id: "atmosphere_troposphere",
    terms: [
      "大气",
      "对流层",
      "电离层",
      "水汽",
      "延迟",
      "气象",
      "gacos",
      "era5",
      "troposphere",
      "atmosphere",
      "ionosphere",
      "tropomi",
      "sentinel-5p",
      "ztd",
      "大気",
      "対流圏",
      "電離圏",
    ],
  },
  {
    id: "soil_moisture",
    terms: [
      "土壤湿度",
      "墒情",
      "soil moisture",
      "eos-04",
      "土壌水分",
    ],
  },
  {
    id: "radar_sar",
    terms: [
      "雷达",
      "合成孔径雷达",
      "后向散射",
      "sar",
      "radar",
      "backscatter",
      "nisar",
      "sentinel-1",
      "alos",
      "palsar",
      "rtc",
      "レーダー",
    ],
  },
  {
    id: "geodesy_earthquake",
    terms: [
      "地震",
      "断层",
      "测地",
      "gnss",
      "gps",
      "earthquake",
      "fault",
      "geodesy",
      "ngl",
      "gem",
      "断層",
      "測地",
    ],
  },
  {
    id: "land_cover_nightlights",
    terms: [
      "土地利用",
      "土地覆盖",
      "夜光",
      "land cover",
      "worldcover",
      "clcd",
      "dynamic world",
      "nighttime",
      "black marble",
      "土地被覆",
      "夜間光",
    ],
  },
];

const CJK_CHAR_RE = /[\u3040-\u30ff\u3400-\u9fff]/;

function isCjkTerm(text: string): boolean {
  return CJK_CHAR_RE.test(text);
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function tokenizeAsciiQuery(text: string): string[] {
  return text
    .split(/[^a-z0-9-]+/)
    .map((tok) => tok.trim())
    .filter((tok) => tok.length > 0);
}

function makeAsciiWordBoundaryRegex(token: string): RegExp {
  return new RegExp(`(?:^|[^a-z0-9])${escapeRegExp(token)}(?:$|[^a-z0-9])`);
}

function matchesSynonymTerm(
  normalized: string,
  queryHasCjk: boolean,
  asciiTokens: readonly string[],
  termLower: string,
): boolean {
  if (termLower === normalized) return true;

  if (isCjkTerm(termLower)) {
    if (!queryHasCjk || normalized.length < 2) return false;
    return termLower.includes(normalized) || normalized.includes(termLower);
  }

  // Multi-word ASCII synonym phrase (e.g. "soil moisture", "water level")
  if (termLower.includes(" ")) {
    if (makeAsciiWordBoundaryRegex(termLower).test(normalized)) return true;
    return normalized.length >= 4 && termLower.startsWith(normalized);
  }

  // Single-token ASCII synonym: exact token match, or prefix match only when token length >= 4
  for (const tok of asciiTokens) {
    if (tok === termLower) return true;
    if (tok.length >= 4 && termLower.startsWith(tok)) return true;
  }
  return false;
}

/**
 * Expands a normalized user query into matching synonym tokens across zh-CN / en / ja.
 * Returns at minimum `[normalizedQuery]` when non-empty.
 */
export function expandRemoteSensingQuery(rawQuery: string): string[] {
  const normalized = rawQuery.trim().toLowerCase();
  if (!normalized) return [];

  const queryHasCjk = isCjkTerm(normalized);
  const asciiTokens = tokenizeAsciiQuery(normalized);

  const expanded = new Set<string>([normalized]);
  for (const group of REMOTE_SENSING_SYNONYM_GROUPS) {
    const matched = group.terms.some((term) =>
      matchesSynonymTerm(normalized, queryHasCjk, asciiTokens, term.toLowerCase()),
    );
    if (matched) {
      for (const term of group.terms) {
        expanded.add(term.toLowerCase());
      }
    }
  }
  return Array.from(expanded);
}

/**
 * Precompiles a reusable O(1)-setup matcher for a query across candidate searchable strings.
 */
export function createRemoteSensingQueryMatcher(
  rawQuery: string,
): (searchableText: string) => boolean {
  const normalized = rawQuery.trim().toLowerCase();
  if (!normalized) return () => true;

  const synonyms = expandRemoteSensingQuery(normalized);
  if (synonyms.length <= 1) {
    return (searchableText: string) => searchableText.toLowerCase().includes(normalized);
  }

  const substringTokens: string[] = [];
  const boundaryRegexes: RegExp[] = [];
  for (const token of synonyms) {
    if (token === normalized) continue;
    if (!isCjkTerm(token) && token.length <= 4) {
      boundaryRegexes.push(makeAsciiWordBoundaryRegex(token));
    } else {
      substringTokens.push(token);
    }
  }

  return (searchableText: string) => {
    const hay = searchableText.toLowerCase();
    if (hay.includes(normalized)) return true;
    for (const token of substringTokens) {
      if (hay.includes(token)) return true;
    }
    for (const re of boundaryRegexes) {
      if (re.test(hay)) return true;
    }
    return false;
  };
}

/**
 * Checks whether a searchable text matches the raw query directly or through
 * curated remote sensing synonyms.
 */
export function matchesRemoteSensingQuery(searchableText: string, rawQuery: string): boolean {
  return createRemoteSensingQueryMatcher(rawQuery)(searchableText);
}
