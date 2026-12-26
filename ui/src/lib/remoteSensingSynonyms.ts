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

/**
 * Expands a normalized user query into matching synonym tokens across zh-CN / en / ja.
 * Returns at minimum `[normalizedQuery]` when non-empty.
 */
export function expandRemoteSensingQuery(rawQuery: string): string[] {
  const normalized = rawQuery.trim().toLowerCase();
  if (!normalized) return [];

  const expanded = new Set<string>([normalized]);
  for (const group of REMOTE_SENSING_SYNONYM_GROUPS) {
    const matched = group.terms.some((term) => {
      const t = term.toLowerCase();
      return t === normalized || (normalized.length >= 2 && (t.includes(normalized) || normalized.includes(t)));
    });
    if (matched) {
      for (const term of group.terms) {
        expanded.add(term.toLowerCase());
      }
    }
  }
  return Array.from(expanded);
}

/**
 * Checks whether a searchable text matches the raw query directly or through
 * curated remote sensing synonyms.
 */
export function matchesRemoteSensingQuery(searchableText: string, rawQuery: string): boolean {
  const normalized = rawQuery.trim().toLowerCase();
  if (!normalized) return true;
  const hay = searchableText.toLowerCase();
  if (hay.includes(normalized)) return true;

  const synonyms = expandRemoteSensingQuery(normalized);
  if (synonyms.length <= 1) return false;
  for (const token of synonyms) {
    if (token !== normalized && hay.includes(token)) {
      return true;
    }
  }
  return false;
}
