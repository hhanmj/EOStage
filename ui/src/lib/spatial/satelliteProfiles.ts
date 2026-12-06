/**
 * Curated Earth-observation satellite catalog metadata.
 *
 * Portions of physical swath, resolution, and NORAD mappings adapted from
 * dev-Armaan/satellites (`src/engine/profiles.ts`), MIT License.
 */

export type SatelliteSensorCategory = "radar" | "open-optical" | "weather-leo" | "crewed" | "other";

export type SatelliteProfile = {
  noradIds?: readonly number[];
  namePattern?: string;
  displayName?: string;
  operator: string;
  category: SatelliteSensorCategory;
  sensorLabel: string;
  swathKm?: number;
  maxOffNadirDeg?: number;
  resolutionM?: number;
  revisitDays?: number;
  daylightOnly?: boolean;
  stacCollection?: string;
  eostageSourceId?: string;
};

export const EO_SATELLITE_PROFILES: readonly SatelliteProfile[] = [
  // ── SAR / InSAR Radar Missions ──
  {
    noradIds: [39634, 62261, 66315],
    namePattern: "^SENTINEL-1[A-Z]$",
    operator: "ESA / Copernicus",
    category: "radar",
    sensorLabel: "C-Band SAR (IW 250 km)",
    swathKm: 250,
    maxOffNadirDeg: 40,
    resolutionM: 20,
    revisitDays: 12,
    eostageSourceId: "science.sentinel-1.standard.v1",
  },
  {
    noradIds: [65053],
    namePattern: "^NISAR\\b",
    displayName: "NISAR",
    operator: "NASA / ISRO",
    category: "radar",
    sensorLabel: "L+S-Band SweepSAR (242 km)",
    swathKm: 242,
    maxOffNadirDeg: 40,
    resolutionM: 10,
    revisitDays: 12,
    eostageSourceId: "science.nisar.gcov.v1",
  },
  {
    noradIds: [39766],
    displayName: "ALOS-2",
    operator: "JAXA",
    category: "radar",
    sensorLabel: "L-Band PALSAR-2",
    swathKm: 70,
    maxOffNadirDeg: 40,
    resolutionM: 3,
    revisitDays: 14,
    eostageSourceId: "alos2",
  },
  {
    noradIds: [60182],
    displayName: "ALOS-4",
    operator: "JAXA",
    category: "radar",
    sensorLabel: "L-Band PALSAR-3 (200 km)",
    swathKm: 200,
    maxOffNadirDeg: 40,
    resolutionM: 3,
    revisitDays: 14,
  },
  {
    noradIds: [43641, 46265],
    namePattern: "^SAOCOM 1[AB]$",
    operator: "CONAE",
    category: "radar",
    sensorLabel: "L-Band SAR",
    maxOffNadirDeg: 40,
    resolutionM: 10,
  },
  {
    noradIds: [31698, 36605],
    operator: "DLR / Airbus",
    category: "radar",
    sensorLabel: "X-Band SAR",
    maxOffNadirDeg: 40,
    resolutionM: 1,
  },
  {
    noradIds: [32382],
    displayName: "RADARSAT-2",
    operator: "MDA",
    category: "radar",
    sensorLabel: "C-Band SAR",
    maxOffNadirDeg: 45,
    resolutionM: 3,
  },
  {
    noradIds: [54754],
    namePattern: "^SWOT\\b",
    displayName: "SWOT",
    operator: "NASA / CNES",
    category: "radar",
    sensorLabel: "KaRIn Interferometer (120 km)",
    swathKm: 120,
    resolutionM: 50,
    revisitDays: 21,
  },
  {
    namePattern: "^GAOFEN-3( 0[23])?$",
    operator: "CNSA",
    category: "radar",
    sensorLabel: "C-Band SAR",
    maxOffNadirDeg: 45,
    resolutionM: 1,
  },
  {
    namePattern: "^(ICEYE-|CAPELLA-|UMBRA-)",
    operator: "Commercial X-SAR",
    category: "radar",
    sensorLabel: "X-Band Spotlight SAR",
    maxOffNadirDeg: 40,
    resolutionM: 0.5,
  },

  // ── Open Optical Multispectral Missions ──
  {
    noradIds: [40697, 42063, 60989],
    namePattern: "^SENTINEL-2[A-C]$",
    operator: "ESA / Copernicus",
    category: "open-optical",
    sensorLabel: "MSI 10m (290 km)",
    swathKm: 290,
    resolutionM: 10,
    revisitDays: 5,
    daylightOnly: true,
    stacCollection: "sentinel-2-l2a",
    eostageSourceId: "science.sentinel-2.l2a.v1",
  },
  {
    noradIds: [39084, 49260],
    namePattern: "^LANDSAT [89]$",
    operator: "USGS / NASA",
    category: "open-optical",
    sensorLabel: "OLI-2 + TIRS (185 km)",
    swathKm: 185,
    resolutionM: 30,
    revisitDays: 16,
    daylightOnly: true,
    stacCollection: "landsat-c2-l2",
    eostageSourceId: "science.landsat.c2l2.v1",
  },

  // ── Polar-Orbit Weather & Thermal Infrared Missions ──
  {
    noradIds: [41335, 43437],
    namePattern: "^SENTINEL-3[AB]$",
    operator: "ESA / EUMETSAT",
    category: "weather-leo",
    sensorLabel: "OLCI + SLSTR (1270 km)",
    swathKm: 1270,
    resolutionM: 300,
    eostageSourceId: "science.sentinel-3.v1",
  },
  {
    noradIds: [25994],
    displayName: "Terra",
    operator: "NASA",
    category: "weather-leo",
    sensorLabel: "MODIS / ASTER (2330 km)",
    swathKm: 2330,
    resolutionM: 250,
  },
  {
    noradIds: [27424],
    displayName: "Aqua",
    operator: "NASA",
    category: "weather-leo",
    sensorLabel: "MODIS / AIRS (2330 km)",
    swathKm: 2330,
    resolutionM: 250,
  },
  {
    noradIds: [37849, 43013, 54234],
    operator: "NASA / NOAA",
    category: "weather-leo",
    sensorLabel: "VIIRS (3040 km)",
    swathKm: 3040,
    resolutionM: 375,
  },
  {
    namePattern: "^FENGYUN 3[DFGH]$",
    operator: "CMA",
    category: "weather-leo",
    sensorLabel: "MERSI (2900 km)",
    swathKm: 2900,
    resolutionM: 250,
  },

  // ── Crewed Stations ──
  {
    noradIds: [25544],
    displayName: "ISS (ZARYA)",
    operator: "NASA / ESA / Roscosmos / JAXA / CSA",
    category: "crewed",
    sensorLabel: "ECOSTRESS / EMIT / Crew Earth Obs",
    swathKm: 400,
  },
  {
    noradIds: [48274],
    displayName: "Tiangong (CSS)",
    operator: "CMSA",
    category: "crewed",
    sensorLabel: "Earth Observation Payloads",
    swathKm: 300,
  },
];

const noradLookup = new Map<number, SatelliteProfile>();
const patternLookup: Array<{ re: RegExp; profile: SatelliteProfile }> = [];
for (const profile of EO_SATELLITE_PROFILES) {
  for (const norad of profile.noradIds ?? []) {
    noradLookup.set(norad, profile);
  }
  if (profile.namePattern) {
    patternLookup.push({ re: new RegExp(profile.namePattern, "i"), profile });
  }
}

export function resolveSatelliteProfile(noradId: number, name?: string): SatelliteProfile | undefined {
  const byId = noradLookup.get(noradId);
  if (byId) return byId;
  if (!name) return undefined;
  const trimmed = name.trim();
  for (const entry of patternLookup) {
    if (entry.re.test(trimmed)) return entry.profile;
  }
  return undefined;
}
