/**
 * Orbital SGP4 propagation, ground track / swath polygon generation, and
 * two-stage (coarse Lipschitz angular bound + golden-section refinement) AOI
 * pass prediction using satellite.js.
 *
 * Algorithmic approach (two-stage Lipschitz coarse step + golden-section
 * closest-approach refinement) adapted from dev-Armaan/satellites (MIT License).
 */

import {
  degreesLat,
  degreesLong,
  eciToGeodetic,
  gstime,
  jday,
  json2satrec,
  sgp4,
  sunPos,
  type EciVec3,
  type OMMJsonObject,
  type SatRec,
} from "satellite.js";
import type { SpatialOmmSatellite } from "../desktopShellBridge.ts";
import { resolveSatelliteProfile, type SatelliteSensorCategory } from "./satelliteProfiles.ts";

const DEG = Math.PI / 180;
const RAD = 180 / Math.PI;
const EARTH_RADIUS_KM = 6371.0;
const EARTH_EQ_RADIUS_KM = 6378.137;
const EARTH_ROT_RAD_S = 7.2921159e-5;
const MU_KM3_S2 = 398600.4418;
const MINUTES_PER_DAY = 1440;
const DAYLIGHT_SUN_ELEV_DEG = 5;
const CREWED_MIN_ELEV_DEG = 10;
const MIN_REVS_PER_DAY = 6;
const MIN_STEP_S = 5;
const MAX_STEP_S = 1800;
const PAD_MS = 20 * 60_000;
const COARSE_MARGIN_RAD = 0.5 * DEG;
const GOLDEN_TOL_MS = 200;

export type PassVerdict = "direct" | "swath" | "visible" | "none";

export type LiveSatellitePoint = {
  noradId: number;
  name: string;
  operator: string;
  category: SatelliteSensorCategory;
  sensorLabel: string;
  lat: number;
  lon: number;
  altKm: number;
  velKmS: number;
  headingDeg: number;
  swathKm: number;
  inclinationDeg: number;
  eccentricity: number;
  periodMin: number;
  revsPerDay: number;
  intlDesignator: string;
  epochIso: string;
  eostageSourceId?: string;
};

export type AoiPassEvent = {
  id: string;
  noradId: number;
  name: string;
  operator: string;
  category: SatelliteSensorCategory;
  sensorLabel: string;
  eostageSourceId?: string;
  tClosestMs: number;
  tStartMs: number;
  tEndMs: number;
  node: "ascending" | "descending";
  groundDistanceKm: number;
  offNadirDeg: number;
  maxElevationDeg: number;
  azimuthDeg: number;
  sunElevationDeg: number;
  swathKm: number;
  verdict: PassVerdict;
  trackCoords: Array<[number, number]>;
  swathRing: Array<[number, number]>;
};

const satrecCache = new WeakMap<SpatialOmmSatellite, SatRec>();

export function toOmmJson(sat: SpatialOmmSatellite): OMMJsonObject {
  return {
    OBJECT_NAME: String(sat.OBJECT_NAME ?? "UNKNOWN"),
    OBJECT_ID: String(sat.OBJECT_ID ?? "0000-000A"),
    EPOCH: String(sat.EPOCH ?? "2026-01-01T00:00:00.000000"),
    MEAN_MOTION: Number(sat.MEAN_MOTION ?? 14.5),
    ECCENTRICITY: Number(sat.ECCENTRICITY ?? 0.0001),
    INCLINATION: Number(sat.INCLINATION ?? 98.0),
    RA_OF_ASC_NODE: Number(sat.RA_OF_ASC_NODE ?? 0),
    ARG_OF_PERICENTER: Number(sat.ARG_OF_PERICENTER ?? 0),
    MEAN_ANOMALY: Number(sat.MEAN_ANOMALY ?? 0),
    EPHEMERIS_TYPE: 0,
    CLASSIFICATION_TYPE: sat.CLASSIFICATION_TYPE === "C" ? "C" : "U",
    NORAD_CAT_ID: Number(sat.NORAD_CAT_ID ?? 0),
    ELEMENT_SET_NO: Number(sat.ELEMENT_SET_NO ?? 999),
    REV_AT_EPOCH: Number(sat.REV_AT_EPOCH ?? 0),
    BSTAR: Number(sat.BSTAR ?? 0),
    MEAN_MOTION_DOT: Number(sat.MEAN_MOTION_DOT ?? 0),
    MEAN_MOTION_DDOT: Number(sat.MEAN_MOTION_DDOT ?? 0),
  };
}

export function satrecFromOmm(sat: SpatialOmmSatellite): SatRec | null {
  const cached = satrecCache.get(sat);
  if (cached) return cached;
  try {
    const rec = json2satrec(toOmmJson(sat));
    satrecCache.set(sat, rec);
    return rec;
  } catch {
    return null;
  }
}

function tsinceMin(satrec: SatRec, ms: number): number {
  const d = new Date(ms);
  const jd = jday(
    d.getUTCFullYear(),
    d.getUTCMonth() + 1,
    d.getUTCDate(),
    d.getUTCHours(),
    d.getUTCMinutes(),
    d.getUTCSeconds() + d.getUTCMilliseconds() / 1000,
  );
  return (jd - satrec.jdsatepoch) * MINUTES_PER_DAY;
}

function subPointAt(
  satrec: SatRec,
  ms: number,
): { lat: number; lon: number; altKm: number; velKmS: number } | null {
  const pv = sgp4(satrec, tsinceMin(satrec, ms));
  if (!pv || !pv.position) return null;
  const pos = pv.position as EciVec3<number>;
  if (!Number.isFinite(pos.x) || !Number.isFinite(pos.y) || !Number.isFinite(pos.z)) return null;
  const vel = pv.velocity as EciVec3<number> | undefined;
  const velKmS =
    vel && Number.isFinite(vel.x) && Number.isFinite(vel.y) && Number.isFinite(vel.z)
      ? Math.sqrt(vel.x * vel.x + vel.y * vel.y + vel.z * vel.z)
      : 7.5;
  const gd = eciToGeodetic(pos, gstime(new Date(ms)));
  const lat = degreesLat(gd.latitude);
  const lon = degreesLong(gd.longitude);
  const altKm = gd.height;
  if (!Number.isFinite(lat) || !Number.isFinite(lon) || !Number.isFinite(altKm)) return null;
  return { lat, lon, altKm, velKmS };
}

export function haversineKm(lat1: number, lon1: number, lat2: number, lon2: number): number {
  const dLat = (lat2 - lat1) * DEG;
  const dLon = (lon2 - lon1) * DEG;
  const a =
    Math.sin(dLat / 2) ** 2 +
    Math.cos(lat1 * DEG) * Math.cos(lat2 * DEG) * Math.sin(dLon / 2) ** 2;
  return 2 * EARTH_RADIUS_KM * Math.asin(Math.min(1, Math.sqrt(a)));
}

export function initialBearingDeg(lat1: number, lon1: number, lat2: number, lon2: number): number {
  const p1 = lat1 * DEG;
  const p2 = lat2 * DEG;
  const dl = (lon2 - lon1) * DEG;
  const y = Math.sin(dl) * Math.cos(p2);
  const x = Math.cos(p1) * Math.sin(p2) - Math.sin(p1) * Math.cos(p2) * Math.cos(dl);
  return ((Math.atan2(y, x) * RAD) % 360 + 360) % 360;
}

function groundRangeAtOffNadirKm(offNadirDeg: number, altKm: number): number {
  if (offNadirDeg <= 0 || altKm <= 0) return 0;
  const alpha = offNadirDeg * DEG;
  const ratio = ((EARTH_RADIUS_KM + altKm) / EARTH_RADIUS_KM) * Math.sin(alpha);
  if (ratio >= 1) {
    return EARTH_RADIUS_KM * Math.acos(EARTH_RADIUS_KM / (EARTH_RADIUS_KM + altKm));
  }
  const earthCentral = Math.asin(ratio) - alpha;
  return Math.max(0, EARTH_RADIUS_KM * earthCentral);
}

function elevationDeg(groundDistKm: number, altKm: number): number {
  if (altKm <= 0) return -90;
  const psi = groundDistKm / EARTH_RADIUS_KM;
  const r = EARTH_RADIUS_KM + altKm;
  const slant = Math.sqrt(
    EARTH_RADIUS_KM ** 2 + r ** 2 - 2 * EARTH_RADIUS_KM * r * Math.cos(psi),
  );
  if (slant < 1e-6) return 90;
  const sinEl = (r * Math.cos(psi) - EARTH_RADIUS_KM) / slant;
  return Math.asin(Math.max(-1, Math.min(1, sinEl))) * RAD;
}

function offNadirDegAtDist(groundDistKm: number, altKm: number): number {
  if (groundDistKm <= 0 || altKm <= 0) return 0;
  const psi = groundDistKm / EARTH_RADIUS_KM;
  const r = EARTH_RADIUS_KM + altKm;
  const slant = Math.sqrt(
    EARTH_RADIUS_KM ** 2 + r ** 2 - 2 * EARTH_RADIUS_KM * r * Math.cos(psi),
  );
  if (slant < 1e-6) return 0;
  return Math.asin(Math.min(1, (EARTH_RADIUS_KM * Math.sin(psi)) / slant)) * RAD;
}

function sunElevationAtDeg(latDeg: number, lonDeg: number, ms: number): number {
  const d = new Date(ms);
  const jd = jday(
    d.getUTCFullYear(),
    d.getUTCMonth() + 1,
    d.getUTCDate(),
    d.getUTCHours(),
    d.getUTCMinutes(),
    d.getUTCSeconds(),
  );
  const sun = sunPos(jd);
  const gm = gstime(d);
  const lstRad = gm + lonDeg * DEG;
  const dec = sun.decl;
  const ha = lstRad - sun.rtasc;
  const cosZenith =
    Math.sin(latDeg * DEG) * Math.sin(dec) +
    Math.cos(latDeg * DEG) * Math.cos(dec) * Math.cos(ha);
  return 90 - Math.acos(Math.max(-1, Math.min(1, cosZenith))) * RAD;
}

function fieldRadiusKm(
  category: SatelliteSensorCategory,
  swathKm: number | undefined,
  maxOffNadirDeg: number | undefined,
  altKm: number,
): number {
  if (category === "crewed") {
    const psi = Math.acos(
      (EARTH_RADIUS_KM * Math.cos(CREWED_MIN_ELEV_DEG * DEG)) / (EARTH_RADIUS_KM + altKm),
    ) - CREWED_MIN_ELEV_DEG * DEG;
    return Math.max(400, EARTH_RADIUS_KM * psi);
  }
  if (maxOffNadirDeg && maxOffNadirDeg > 0) {
    return Math.max((swathKm ?? 0) / 2, groundRangeAtOffNadirKm(maxOffNadirDeg, altKm));
  }
  if (swathKm && swathKm > 0) {
    return swathKm / 2;
  }
  return 450;
}

function offsetPoint(latDeg: number, lonDeg: number, bearingDegVal: number, distKm: number): [number, number] {
  const br = bearingDegVal * DEG;
  const ang = distKm / EARTH_RADIUS_KM;
  const lat1 = latDeg * DEG;
  const lon1 = lonDeg * DEG;
  const lat2 = Math.asin(
    Math.sin(lat1) * Math.cos(ang) + Math.cos(lat1) * Math.sin(ang) * Math.cos(br),
  );
  const lon2 =
    lon1 +
    Math.atan2(
      Math.sin(br) * Math.sin(ang) * Math.cos(lat1),
      Math.cos(ang) - Math.sin(lat1) * Math.sin(lat2),
    );
  const normLon = (((lon2 * RAD) + 540) % 360) - 180;
  return [normLon, lat2 * RAD];
}

export function buildGroundTrackAndSwath(
  satrec: SatRec,
  centerMs: number,
  swathKm = 250,
  halfWindowMin = 8,
): { trackCoords: Array<[number, number]>; swathRing: Array<[number, number]> } {
  const stepMs = 20_000;
  const halfMs = halfWindowMin * 60_000;
  const samples: Array<{ lat: number; lon: number }> = [];
  for (let t = centerMs - halfMs; t <= centerMs + halfMs; t += stepMs) {
    const pt = subPointAt(satrec, t);
    if (pt) samples.push({ lat: pt.lat, lon: pt.lon });
  }
  if (samples.length < 2) {
    return { trackCoords: [], swathRing: [] };
  }

  // Filter jumps at the antimeridian so GeoJSON line/polygon stays valid without wraparound stripes
  const contiguous: Array<{ lat: number; lon: number }> = [samples[0]];
  for (let i = 1; i < samples.length; i++) {
    if (Math.abs(samples[i].lon - samples[i - 1].lon) > 120) break;
    contiguous.push(samples[i]);
  }
  if (contiguous.length < 2) {
    return {
      trackCoords: samples.map((s) => [s.lon, s.lat]),
      swathRing: [],
    };
  }

  const halfSwathKm = Math.max(20, swathKm / 2);
  const trackCoords: Array<[number, number]> = [];
  const leftSide: Array<[number, number]> = [];
  const rightSide: Array<[number, number]> = [];
  for (let i = 0; i < contiguous.length; i++) {
    const prev = contiguous[Math.max(0, i - 1)];
    const cur = contiguous[i];
    const next = contiguous[Math.min(contiguous.length - 1, i + 1)];
    const heading = initialBearingDeg(prev.lat, prev.lon, next.lat, next.lon);
    trackCoords.push([cur.lon, cur.lat]);
    leftSide.push(offsetPoint(cur.lat, cur.lon, heading - 90, halfSwathKm));
    rightSide.push(offsetPoint(cur.lat, cur.lon, heading + 90, halfSwathKm));
  }
  const swathRing = [...leftSide, ...rightSide.reverse(), leftSide[0]];
  return { trackCoords, swathRing };
}

export function buildFullOrbitTrackSegments(
  satrec: SatRec,
  centerMs: number,
  periodMin = 98,
): Array<Array<[number, number]>> {
  const effPeriod = Math.max(40, Math.min(240, Number.isFinite(periodMin) ? periodMin : 98));
  const halfMs = (effPeriod / 2) * 60_000;
  const stepMs = 30_000;
  const segments: Array<Array<[number, number]>> = [];
  let current: Array<[number, number]> = [];
  for (let t = centerMs - halfMs; t <= centerMs + halfMs; t += stepMs) {
    const pt = subPointAt(satrec, t);
    if (!pt) continue;
    if (current.length > 0 && Math.abs(pt.lon - current[current.length - 1][0]) > 120) {
      if (current.length >= 2) segments.push(current);
      current = [[pt.lon, pt.lat]];
    } else {
      current.push([pt.lon, pt.lat]);
    }
  }
  if (current.length >= 2) segments.push(current);
  return segments;
}

export function propagateLiveSatellites(
  satellites: readonly SpatialOmmSatellite[],
  nowMs: number,
  maxCount = 260,
): LiveSatellitePoint[] {
  const profiledList: Array<{ sat: SpatialOmmSatellite; profile: ReturnType<typeof resolveSatelliteProfile> }> = [];
  const otherList: Array<{ sat: SpatialOmmSatellite; profile: undefined }> = [];
  for (const sat of satellites) {
    const noradId = Number(sat.NORAD_CAT_ID ?? 0);
    if (!Number.isFinite(noradId) || noradId <= 0) continue;
    const rawName = String(sat.OBJECT_NAME ?? "").trim();
    const profile = resolveSatelliteProfile(noradId, rawName);
    if (profile) {
      profiledList.push({ sat, profile });
    } else {
      otherList.push({ sat, profile: undefined });
    }
  }
  const ordered = [...profiledList, ...otherList];

  const out: LiveSatellitePoint[] = [];
  for (const { sat, profile } of ordered) {
    const noradId = Number(sat.NORAD_CAT_ID ?? 0);
    const rawName = String(sat.OBJECT_NAME ?? "").trim();
    const satrec = satrecFromOmm(sat);
    if (!satrec) continue;
    const cur = subPointAt(satrec, nowMs);
    if (!cur) continue;
    const ahead = subPointAt(satrec, nowMs + 5000);
    const headingDeg = ahead
      ? initialBearingDeg(cur.lat, cur.lon, ahead.lat, ahead.lon)
      : 192;
    const revsPerDay = Number(sat.MEAN_MOTION ?? 0);
    const periodMin =
      Number.isFinite(revsPerDay) && revsPerDay > 0 ? Math.round((1440 / revsPerDay) * 10) / 10 : 98;

    out.push({
      noradId,
      name: profile?.displayName ?? rawName ?? `NORAD ${noradId}`,
      operator: profile?.operator ?? "Other EO",
      category: profile?.category ?? "other",
      sensorLabel: profile?.sensorLabel ?? "Earth Observation",
      lat: cur.lat,
      lon: cur.lon,
      altKm: Math.round(cur.altKm),
      velKmS: Math.round(cur.velKmS * 100) / 100,
      headingDeg,
      swathKm: profile?.swathKm ?? 220,
      inclinationDeg: Math.round(Number(sat.INCLINATION ?? 0) * 100) / 100,
      eccentricity: Number(sat.ECCENTRICITY ?? 0),
      periodMin,
      revsPerDay: Math.round(revsPerDay * 100) / 100,
      intlDesignator: String(sat.OBJECT_ID ?? ""),
      epochIso: String(sat.EPOCH ?? ""),
      eostageSourceId: profile?.eostageSourceId,
    });
    if (out.length >= maxCount) break;
  }
  return out;
}

function goldenMin(f: (t: number) => number, a: number, b: number): number {
  const g = (Math.sqrt(5) - 1) / 2;
  let x1 = b - g * (b - a);
  let x2 = a + g * (b - a);
  let f1 = f(x1);
  let f2 = f(x2);
  while (b - a > GOLDEN_TOL_MS) {
    if (f1 <= f2) {
      b = x2;
      x2 = x1;
      f2 = f1;
      x1 = b - g * (b - a);
      f1 = f(x1);
    } else {
      a = x1;
      x1 = x2;
      f1 = f2;
      x2 = a + g * (b - a);
      f2 = f(x2);
    }
  }
  return (a + b) / 2;
}

function classifyPassVerdict(
  category: SatelliteSensorCategory,
  groundDistKm: number,
  maxElevDeg: number,
  swathKm: number,
  maxOffNadirDeg: number | undefined,
  daylightOnly: boolean | undefined,
  sunElevDeg: number,
  altKm: number,
): PassVerdict {
  if (daylightOnly && sunElevDeg < DAYLIGHT_SUN_ELEV_DEG) {
    return maxElevDeg >= 15 ? "visible" : "none";
  }
  const halfSwath = Math.max(15, swathKm / 2);
  if (groundDistKm <= Math.min(45, halfSwath * 0.35) || maxElevDeg >= 78) {
    return "direct";
  }
  if (groundDistKm <= halfSwath) {
    return "swath";
  }
  if (maxOffNadirDeg) {
    const regardKm = groundRangeAtOffNadirKm(maxOffNadirDeg, altKm);
    if (groundDistKm <= regardKm) {
      return "swath";
    }
  }
  if (maxElevDeg >= CREWED_MIN_ELEV_DEG) {
    return "visible";
  }
  return "none";
}

export function predictAoiPasses(
  satellites: readonly SpatialOmmSatellite[],
  aoiCenter: { lat: number; lon: number },
  windowStartMs: number,
  windowEndMs: number,
  sensorFilter: "all" | SatelliteSensorCategory = "all",
): AoiPassEvent[] {
  const passes: AoiPassEvent[] = [];
  const latRad = aoiCenter.lat * DEG;
  const lonRad = aoiCenter.lon * DEG;
  const ux = Math.cos(latRad) * Math.cos(lonRad);
  const uy = Math.cos(latRad) * Math.sin(lonRad);
  const uz = Math.sin(latRad);

  for (const sat of satellites) {
    const noradId = Number(sat.NORAD_CAT_ID ?? 0);
    if (!Number.isFinite(noradId) || noradId <= 0) continue;
    const rawName = String(sat.OBJECT_NAME ?? "").trim();
    const profile = resolveSatelliteProfile(noradId, rawName);
    if (!profile) continue;
    if (sensorFilter !== "all" && profile.category !== sensorFilter) continue;

    const meanMotion = Number(sat.MEAN_MOTION ?? 0);
    if (!Number.isFinite(meanMotion) || meanMotion < MIN_REVS_PER_DAY) continue;

    const satrec = satrecFromOmm(sat);
    if (!satrec) continue;

    const nRadS = (meanMotion * 2 * Math.PI) / 86_400;
    const ecc = Math.min(0.95, Math.max(0, Number(sat.ECCENTRICITY ?? 0)));
    const aKm = Math.cbrt(MU_KM3_S2 / (nRadS * nRadS));
    const nuDotMax = (nRadS * (1 + ecc) ** 2) / (1 - ecc * ecc) ** 1.5;
    const omegaMax = nuDotMax * 1.1 + EARTH_ROT_RAD_S;
    const apogeeAltKm = Math.max(250, aKm * (1 + ecc) - EARTH_EQ_RADIUS_KM + 30);

    const searchRadiusKm = Math.max(
      fieldRadiusKm(profile.category, profile.swathKm, profile.maxOffNadirDeg, apogeeAltKm),
      450,
    );
    const thetaF = searchRadiusKm / EARTH_RADIUS_KM + COARSE_MARGIN_RAD;

    const thetaAt = (ms: number): number => {
      const pv = sgp4(satrec, tsinceMin(satrec, ms));
      if (!pv || !pv.position) return Number.NaN;
      const { x, y, z } = pv.position as EciVec3<number>;
      const g = gstime(new Date(ms));
      const c = Math.cos(g);
      const s = Math.sin(g);
      const norm = Math.sqrt(x * x + y * y + z * z);
      if (!Number.isFinite(norm) || norm < 1) return Number.NaN;
      const dot = (x * (c * ux - s * uy) + y * (s * ux + c * uy) + z * uz) / norm;
      return Math.acos(Math.max(-1, Math.min(1, dot)));
    };

    const tA = windowStartMs - PAD_MS;
    const tB = windowEndMs + PAD_MS;
    const clusters: Array<[number, number]> = [];
    let cA = Number.NaN;
    let cB = Number.NaN;
    let prevT = Number.NaN;
    let prevTh = Number.NaN;
    let failures = 0;

    for (let t = tA; ; ) {
      const th = thetaAt(t);
      if (!Number.isFinite(th)) {
        if (++failures > 30) break;
        if (!Number.isNaN(cA)) clusters.push([cA, cB]);
        cA = Number.NaN;
        prevT = Number.NaN;
        if (t >= tB) break;
        t = Math.min(tB, t + 600_000);
        continue;
      }
      if (!Number.isNaN(prevT)) {
        const lowerBound = (prevTh + th - omegaMax * ((t - prevT) / 1000)) / 2;
        if (lowerBound <= thetaF || th <= thetaF || prevTh <= thetaF) {
          if (Number.isNaN(cA)) cA = prevT;
          cB = t;
        } else if (!Number.isNaN(cA)) {
          clusters.push([cA, cB]);
          cA = Number.NaN;
        }
      }
      prevT = t;
      prevTh = th;
      if (t >= tB) break;
      const stepSec = Math.min(MAX_STEP_S, Math.max(MIN_STEP_S, Math.abs(th - thetaF) / omegaMax));
      t = Math.min(tB, t + stepSec * 1000);
    }
    if (!Number.isNaN(cA)) clusters.push([cA, cB]);

    const distAt = (ms: number): number => {
      const p = subPointAt(satrec, ms);
      return p ? haversineKm(aoiCenter.lat, aoiCenter.lon, p.lat, p.lon) : 1e9;
    };

    for (const [startMs, endMs] of clusters) {
      const tClosestMs = Math.round(goldenMin(distAt, startMs, endMs));
      if (tClosestMs < windowStartMs || tClosestMs > windowEndMs) continue;
      const sub = subPointAt(satrec, tClosestMs);
      const before = subPointAt(satrec, tClosestMs - 2000);
      const after = subPointAt(satrec, tClosestMs + 2000);
      if (!sub || !before || !after) continue;

      const dKm = haversineKm(aoiCenter.lat, aoiCenter.lon, sub.lat, sub.lon);
      const swathKm = profile.swathKm ?? 220;
      const maxElevDeg = elevationDeg(dKm, sub.altKm);
      const sunElevDeg = sunElevationAtDeg(aoiCenter.lat, aoiCenter.lon, tClosestMs);
      const verdict = classifyPassVerdict(
        profile.category,
        dKm,
        maxElevDeg,
        swathKm,
        profile.maxOffNadirDeg,
        profile.daylightOnly,
        sunElevDeg,
        sub.altKm,
      );
      if (verdict === "none") continue;

      const { trackCoords, swathRing } = buildGroundTrackAndSwath(satrec, tClosestMs, swathKm, 6);
      passes.push({
        id: `${noradId}-${Math.round(tClosestMs / 60_000)}`,
        noradId,
        name: profile.displayName ?? rawName ?? `NORAD ${noradId}`,
        operator: profile.operator,
        category: profile.category,
        sensorLabel: profile.sensorLabel,
        eostageSourceId: profile.eostageSourceId,
        tClosestMs,
        tStartMs: tClosestMs - 180_000,
        tEndMs: tClosestMs + 180_000,
        node: after.lat >= before.lat ? "ascending" : "descending",
        groundDistanceKm: Math.round(dKm * 10) / 10,
        offNadirDeg: Math.round(offNadirDegAtDist(dKm, sub.altKm) * 10) / 10,
        maxElevationDeg: Math.round(maxElevDeg * 10) / 10,
        azimuthDeg: Math.round(initialBearingDeg(aoiCenter.lat, aoiCenter.lon, sub.lat, sub.lon)),
        sunElevationDeg: Math.round(sunElevDeg * 10) / 10,
        swathKm,
        verdict,
        trackCoords,
        swathRing,
      });
    }
  }

  passes.sort((a, b) => a.tClosestMs - b.tClosestMs);
  return passes;
}
