/**
 * Real-time solar subsolar point & GeoJSON day/night terminator generator.
 * Reuses satellite.js astronomical ephemeris (`sunPos`, `jday`, `gstime`) so the
 * terminator shadow tracks simulated orbital timeline playback accurately.
 */

import { gstime, jday, sunPos } from "satellite.js";

const DEG = Math.PI / 180;
const RAD = 180 / Math.PI;

export type SubsolarPoint = {
  lat: number;
  lon: number;
};

function normalizeLonDeg(lon: number): number {
  return (((lon + 540) % 360) + 360) % 360 - 180;
}

export function computeSubsolarPoint(ms: number): SubsolarPoint {
  const d = new Date(ms);
  const jd = jday(
    d.getUTCFullYear(),
    d.getUTCMonth() + 1,
    d.getUTCDate(),
    d.getUTCHours(),
    d.getUTCMinutes(),
    d.getUTCSeconds() + d.getUTCMilliseconds() / 1000,
  );
  const sun = sunPos(jd);
  const gm = gstime(d);
  return {
    lat: sun.decl * RAD,
    lon: normalizeLonDeg((sun.rtasc - gm) * RAD),
  };
}

export function buildDayNightTerminatorGeoJson(ms: number): GeoJSON.FeatureCollection {
  const sub = computeSubsolarPoint(ms);
  // Avoid division by zero right on equinox crossings while preserving hemisphere polarity.
  const effDeclDeg =
    Math.abs(sub.lat) < 0.05 ? (sub.lat >= 0 ? 0.05 : -0.05) : sub.lat;
  const tanDecl = Math.tan(effDeclDeg * DEG);
  const sunLonRad = sub.lon * DEG;

  const lineCoords: Array<[number, number]> = [];
  for (let lon = -180; lon <= 180; lon += 3) {
    const cosH = Math.cos(lon * DEG - sunLonRad);
    const latDeg = Math.atan(-cosH / tanDecl) * RAD;
    const clampedLat = Math.max(-89.9, Math.min(89.9, latDeg));
    lineCoords.push([lon, Number(clampedLat.toFixed(4))]);
  }

  const darkPoleLat = sub.lat >= 0 ? -89.9 : 89.9;
  const nightRing: Array<[number, number]> = [
    ...lineCoords,
    [180, darkPoleLat],
    [-180, darkPoleLat],
    lineCoords[0],
  ];

  return {
    type: "FeatureCollection",
    features: [
      {
        type: "Feature",
        properties: {
          kind: "night",
          subsolarLat: Number(sub.lat.toFixed(3)),
          subsolarLon: Number(sub.lon.toFixed(3)),
        },
        geometry: {
          type: "Polygon",
          coordinates: [nightRing],
        },
      },
      {
        type: "Feature",
        properties: {
          kind: "terminator",
          subsolarLat: Number(sub.lat.toFixed(3)),
          subsolarLon: Number(sub.lon.toFixed(3)),
        },
        geometry: {
          type: "LineString",
          coordinates: lineCoords,
        },
      },
    ],
  };
}
