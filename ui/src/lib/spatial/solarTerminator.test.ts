import assert from "node:assert/strict";
import test from "node:test";
import { buildDayNightTerminatorGeoJson, computeSubsolarPoint } from "./solarTerminator.ts";

function pointInRing(lon: number, lat: number, ring: Array<[number, number]>): boolean {
  let inside = false;
  for (let i = 0, j = ring.length - 1; i < ring.length; j = i++) {
    const [xi, yi] = ring[i];
    const [xj, yj] = ring[j];
    const intersect = yi > lat !== yj > lat && lon < ((xj - xi) * (lat - yi)) / (yj - yi) + xi;
    if (intersect) inside = !inside;
  }
  return inside;
}

test("solarTerminator places night polygon on winter pole and avoids NaN across solstices & equinox", () => {
  const juneSolstice = Date.UTC(2026, 5, 21, 12, 0, 0);
  const juneSub = computeSubsolarPoint(juneSolstice);
  assert.ok(juneSub.lat > 20 && juneSub.lat < 24, `expected northern summer sun, got ${juneSub.lat}`);
  const juneGeo = buildDayNightTerminatorGeoJson(juneSolstice);
  const juneNight = juneGeo.features.find((f) => f.properties?.kind === "night");
  const juneLine = juneGeo.features.find((f) => f.properties?.kind === "terminator");
  assert.ok(juneNight && juneNight.geometry.type === "Polygon");
  assert.ok(juneLine && juneLine.geometry.type === "LineString");
  const juneRing = juneNight.geometry.coordinates[0] as Array<[number, number]>;
  assert.deepEqual(juneRing[0], juneRing[juneRing.length - 1]);
  assert.ok(juneRing.every(([x, y]) => Number.isFinite(x) && Number.isFinite(y)));
  // Subsolar noon point is sunlit; high southern latitude is dark in June
  assert.equal(pointInRing(juneSub.lon, juneSub.lat, juneRing), false);
  assert.equal(pointInRing(0, -85, juneRing), true);

  const decSolstice = Date.UTC(2026, 11, 21, 12, 0, 0);
  const decSub = computeSubsolarPoint(decSolstice);
  assert.ok(decSub.lat < -20 && decSub.lat > -24, `expected southern summer sun, got ${decSub.lat}`);
  const decGeo = buildDayNightTerminatorGeoJson(decSolstice);
  const decNight = decGeo.features.find((f) => f.properties?.kind === "night");
  assert.ok(decNight && decNight.geometry.type === "Polygon");
  const decRing = decNight.geometry.coordinates[0] as Array<[number, number]>;
  assert.equal(pointInRing(decSub.lon, decSub.lat, decRing), false);
  assert.equal(pointInRing(0, 85, decRing), true);

  const vernalEquinox = Date.UTC(2026, 2, 20, 14, 46, 0);
  const eqGeo = buildDayNightTerminatorGeoJson(vernalEquinox);
  const eqNight = eqGeo.features.find((f) => f.properties?.kind === "night");
  assert.ok(eqNight && eqNight.geometry.type === "Polygon");
  const eqRing = eqNight.geometry.coordinates[0] as Array<[number, number]>;
  assert.ok(eqRing.every(([x, y]) => Number.isFinite(x) && Number.isFinite(y)));
});
