import assert from "node:assert/strict";
import test from "node:test";
import {
  haversineDistanceMeters,
  metersPerPixel,
  resolveMetricScale,
  sampleMapLibreMetersPerPixel,
} from "./mapScale.ts";

function assertClose(actual: number, expected: number, relativeTolerance: number, message?: string) {
  const diff = Math.abs(actual - expected);
  const limit = Math.abs(expected) * relativeTolerance;
  assert.ok(
    diff <= limit,
    message ?? `expected ${actual} to be within ${(relativeTolerance * 100).toFixed(3)}% of ${expected} (diff=${diff})`,
  );
}

test("2D Leaflet metersPerPixel matches exact 256px Web Mercator resolution across zoom and latitude", () => {
  // Equator, zoom 0: 40,075,016.686 / 256 = 156,543.0339 m/px
  assertClose(metersPerPixel(0, 0), 156_543.0339, 1e-6);
  // Equator, zoom 10: 156,543.0339 / 1024 = 152.87405657 m/px
  assertClose(metersPerPixel(0, 10), 152.87405657, 1e-6);
  // Latitude 60 deg (cos 60 = 0.5), zoom 10: exact half of equator
  assertClose(metersPerPixel(60, 10), 76.43702828, 1e-6);
  // Latitude 30 deg (cos 30 = sqrt(3)/2), zoom 5: 4891.9698 * cos(30°) = 4236.5698 m/px
  assertClose(metersPerPixel(30, 5), 4_236.5698, 1e-5);
  // MapLibre 512px tile size is exactly half of 256px Leaflet formula at the same zoom
  assertClose(metersPerPixel(0, 5, 512), metersPerPixel(0, 5, 256) / 2, 1e-9);
});

test("haversineDistanceMeters computes accurate geodesic distances including antimeridian crossings", () => {
  // 1 degree along equator ~= 111,195 m (IUGG mean radius 6,371,008.8 m)
  assertClose(haversineDistanceMeters([0, 0], [1, 0]), 111_195.08, 1e-4);
  // 1 degree along 60°N ~= 55,597.5 m
  assertClose(haversineDistanceMeters([10, 60], [11, 60]), 55_597.54, 1e-4);
  // Crossing the antimeridian from 179.5°E to -179.5°W is also 1 degree along equator
  assertClose(haversineDistanceMeters([179.5, 0], [-179.5, 0]), 111_195.08, 1e-4);
});

test("3D MapLibre scale sampling measures exact ground meters-per-pixel across latitude, pitch, and 512px scale", () => {
  // Simulate MapLibre flat 512px Mercator at zoom 5, equator (16,384 px = 360 deg)
  const worldPxZ5 = 512 * 2 ** 5;
  const degPerPxZ5 = 360 / worldPxZ5;
  const equatorRes = sampleMapLibreMetersPerPixel({
    width: 1000,
    height: 600,
    unproject: ([x]) => ({ lng: (x - 500) * degPerPxZ5, lat: 0 }),
    fallbackLatitude: 0,
    fallbackZoom: 5,
  });
  // MapLibre zoom 5 at equator is ~2,443.24 m/px (NOT Leaflet's ~4,891.97 m/px)
  assertClose(equatorRes, 2_443.24, 2e-3);
  assert.ok(equatorRes < metersPerPixel(0, 5, 256) * 0.55);

  // At latitude 60°N, geodesic horizontal ground distance per pixel is cos(60°) = 0.5x equator
  const lat60Res = sampleMapLibreMetersPerPixel({
    width: 1000,
    height: 600,
    unproject: ([x]) => ({ lng: (x - 500) * degPerPxZ5, lat: 60 }),
    fallbackLatitude: 60,
    fallbackZoom: 5,
  });
  assertClose(lat60Res, equatorRes * 0.5, 1e-3);

  // Pitched camera where ground foreshortening spreads 1.6x more longitude across center horizontal span
  const pitchedRes = sampleMapLibreMetersPerPixel({
    width: 1000,
    height: 600,
    unproject: ([x]) => ({ lng: (x - 500) * degPerPxZ5 * 1.6, lat: 0 }),
    fallbackLatitude: 0,
    fallbackZoom: 5,
  });
  assertClose(pitchedRes, equatorRes * 1.6, 1e-3);

  // Antimeridian-centered viewport still computes narrow geodesic distance
  const antimeridianRes = sampleMapLibreMetersPerPixel({
    width: 1000,
    height: 600,
    unproject: ([x]) => {
      let lng = 180 + (x - 500) * degPerPxZ5;
      if (lng > 180) lng -= 360;
      return { lng, lat: 0 };
    },
    fallbackLatitude: 0,
    fallbackZoom: 5,
  });
  assertClose(antimeridianRes, equatorRes, 1e-3);
});

test("3D MapLibre scale sampling handles partial limb miss and falls back safely to 512px scale when off-globe", () => {
  const worldPxZ4 = 512 * 2 ** 4;
  const degPerPxZ4 = 360 / worldPxZ4;

  // Wide span (cx +- 50) misses globe limb, tighter span (cx +- 10) hits globe
  const limbRes = sampleMapLibreMetersPerPixel({
    width: 1000,
    height: 600,
    unproject: ([x]) => (Math.abs(x - 500) > 20 ? null : { lng: (x - 500) * degPerPxZ4, lat: 0 }),
    fallbackLatitude: 0,
    fallbackZoom: 4,
  });
  assertClose(limbRes, 4_886.49, 2e-3);

  // Entirely off-globe falls back to 512px MapLibre Mercator formula (not 256px Leaflet)
  const fallbackRes = sampleMapLibreMetersPerPixel({
    width: 1000,
    height: 600,
    unproject: () => null,
    fallbackLatitude: 30,
    fallbackZoom: 5,
  });
  assertClose(fallbackRes, metersPerPixel(30, 5, 512), 1e-9);

  // Throwing unproject or invalid latitude (>90) also falls back safely
  const throwingRes = sampleMapLibreMetersPerPixel({
    width: 1000,
    height: 600,
    unproject: () => { throw new Error("off-globe"); },
    fallbackLatitude: 0,
    fallbackZoom: 6,
  });
  assertClose(throwingRes, metersPerPixel(0, 6, 512), 1e-9);
});

test("resolveMetricScale picks crisp 1/2/5 rounded distances and exact pixel widths", () => {
  assert.deepEqual(resolveMetricScale(1000, 88), { widthPx: 50, label: "50 km" });
  assert.deepEqual(resolveMetricScale(1, 88), { widthPx: 50, label: "50 m" });
  assert.deepEqual(resolveMetricScale(2443.24, 88), { widthPx: 82, label: "200 km" });
  assert.deepEqual(resolveMetricScale(0, 88), { widthPx: 0, label: "—" });
});
