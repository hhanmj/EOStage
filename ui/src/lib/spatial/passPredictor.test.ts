import assert from "node:assert/strict";
import test from "node:test";
import type { SpatialOmmSatellite } from "../desktopShellBridge.ts";
import {
  buildFullOrbitTrackSegments,
  buildGroundTrackAndSwath,
  predictAoiPasses,
  propagateLiveSatellites,
  satrecFromOmm,
} from "./passPredictor.ts";
import {
  isCatalogEquivalent,
  OFFLINE_EO_ORBIT_SNAPSHOT,
  OFFLINE_EO_SNAPSHOT_EPOCH_ISO,
  validateOnlineOrbitCatalog,
} from "./offlineOrbitSnapshot.ts";
import { createOrbitPropagatorClient } from "./orbitWorkerClient.ts";

// Synthetic Sentinel-1A like sun-synchronous OMM record around 2026-11-19
const SYNTHETIC_SENTINEL1A: SpatialOmmSatellite = {
  OBJECT_NAME: "SENTINEL-1A",
  OBJECT_ID: "2014-016A",
  EPOCH: "2026-11-19T00:00:00.000000",
  MEAN_MOTION: 14.591982,
  ECCENTRICITY: 0.000138,
  INCLINATION: 98.1818,
  RA_OF_ASC_NODE: 325.4,
  ARG_OF_PERICENTER: 90.0,
  MEAN_ANOMALY: 120.0,
  NORAD_CAT_ID: 39634,
  BSTAR: 0.00021,
  MEAN_MOTION_DOT: 0.000003,
};

const SYNTHETIC_SENTINEL2A: SpatialOmmSatellite = {
  OBJECT_NAME: "SENTINEL-2A",
  OBJECT_ID: "2015-028A",
  EPOCH: "2026-11-19T00:00:00.000000",
  MEAN_MOTION: 14.30818,
  ECCENTRICITY: 0.00012,
  INCLINATION: 98.569,
  RA_OF_ASC_NODE: 45.2,
  ARG_OF_PERICENTER: 90.0,
  MEAN_ANOMALY: 240.0,
  NORAD_CAT_ID: 40697,
  BSTAR: 0.00015,
  MEAN_MOTION_DOT: 0.000002,
};

test("passPredictor propagates live positions with velocity/orbital elements, full split orbit tracks, and multi-day passes", () => {
  const epochMs = Date.UTC(2026, 10, 19, 12, 0, 0);
  const live = propagateLiveSatellites([SYNTHETIC_SENTINEL1A, SYNTHETIC_SENTINEL2A], epochMs);
  assert.equal(live.length, 2);
  assert.equal(live[0].noradId, 39634);
  assert.equal(live[0].category, "radar");
  assert.ok(live[0].lat >= -90 && live[0].lat <= 90);
  assert.ok(live[0].lon >= -180 && live[0].lon <= 180);
  assert.ok(live[0].altKm > 600 && live[0].altKm < 900, `unexpected altKm=${live[0].altKm}`);
  assert.ok(live[0].velKmS > 6.5 && live[0].velKmS < 8.5, `unexpected velKmS=${live[0].velKmS}`);
  assert.ok(live[0].periodMin > 90 && live[0].periodMin < 110, `unexpected period=${live[0].periodMin}`);
  assert.ok(Math.abs(live[0].inclinationDeg - 98.1818) < 0.01);
  assert.equal(live[0].eostageSourceId, "science.sentinel-1.standard.v1");

  const rec = satrecFromOmm(SYNTHETIC_SENTINEL1A);
  assert.ok(rec, "satrecFromOmm must succeed on synthetic OMM");
  const track = buildGroundTrackAndSwath(rec, epochMs, 250, 4);
  assert.ok(track.trackCoords.length >= 10, "ground track samples must be populated");
  assert.ok(track.swathRing.length >= 20, "swath polygon must be closed around track");

  const segments = buildFullOrbitTrackSegments(rec, epochMs, live[0].periodMin);
  assert.ok(segments.length >= 1, "full orbit track must yield at least 1 segment");
  for (const seg of segments) {
    assert.ok(seg.length >= 2);
    for (let i = 1; i < seg.length; i++) {
      assert.ok(Math.abs(seg[i][0] - seg[i - 1][0]) <= 120, "antimeridian jump must split segments");
    }
  }

  // Search a +/- 4 day window over Luding, Sichuan (~29.65N, 102.15E)
  const passes = predictAoiPasses(
    [SYNTHETIC_SENTINEL1A, SYNTHETIC_SENTINEL2A],
    { lat: 29.65, lon: 102.15 },
    epochMs - 4 * 86_400_000,
    epochMs + 4 * 86_400_000,
  );
  assert.ok(passes.length >= 2, `expected S1/S2 passes in 8-day window, got ${passes.length}`);
  assert.ok(
    passes.some((p) => p.noradId === 39634 && (p.node === "ascending" || p.node === "descending")),
    "expected Sentinel-1 pass with ascending/descending node",
  );
  const opticalOnly = predictAoiPasses(
    [SYNTHETIC_SENTINEL1A, SYNTHETIC_SENTINEL2A],
    { lat: 29.65, lon: 102.15 },
    epochMs - 4 * 86_400_000,
    epochMs + 4 * 86_400_000,
    "open-optical",
  );
  assert.ok(opticalOnly.every((p) => p.category === "open-optical"));
});

test("offlineOrbitSnapshot validates online catalog completeness and orbitWorkerClient falls back cleanly in Node/jsdom", async () => {
  assert.ok(OFFLINE_EO_ORBIT_SNAPSHOT.length >= 20);
  assert.ok(OFFLINE_EO_SNAPSHOT_EPOCH_ISO.length >= 10);

  // Silent completeness rejects truncated feeds while explicit refresh admits small mock sets
  const truncated = validateOnlineOrbitCatalog(
    [SYNTHETIC_SENTINEL1A, SYNTHETIC_SENTINEL2A],
    OFFLINE_EO_ORBIT_SNAPSHOT,
    { requireCompleteness: true },
  );
  assert.equal(truncated.ok, false);

  const manualRefresh = validateOnlineOrbitCatalog(
    [SYNTHETIC_SENTINEL1A, SYNTHETIC_SENTINEL2A],
    OFFLINE_EO_ORBIT_SNAPSHOT,
    { requireCompleteness: false },
  );
  assert.equal(manualRefresh.ok, true);
  assert.equal(manualRefresh.validSatellites.length, 2);

  assert.equal(isCatalogEquivalent(OFFLINE_EO_ORBIT_SNAPSHOT, [...OFFLINE_EO_ORBIT_SNAPSHOT]), true);

  const client = createOrbitPropagatorClient();
  client.setCatalog(OFFLINE_EO_ORBIT_SNAPSHOT);
  let delivered: number = 0;
  client.propagate(Date.now(), 260, (pts) => {
    delivered = pts.length;
  });
  assert.ok(delivered >= 20, `expected synchronous fallback propagation of offline snapshot, got ${delivered}`);
  client.dispose();
});
