import assert from "node:assert/strict";
import test from "node:test";
import { translate } from "../i18n/index.ts";
import { satellitePlatformStatus } from "./satellitePlatformStatus.ts";

test("Sentinel-1 mission status distinguishes retired archives from operational spacecraft", () => {
  const retiredA = satellitePlatformStatus("Sentinel-1A", "en");
  assert.equal(retiredA.period, "2014-04 ~ 2026-06");
  assert.equal(retiredA.status, "retired");
  assert.match(retiredA.statusLabel, /retired/i);
  assert.match(retiredA.statusLabel, /archive/i);

  const retiredB = satellitePlatformStatus("S1B", "en");
  assert.equal(retiredB.period, "2016-04 ~ 2021-12");
  assert.match(retiredB.statusLabel, /retired/i);
  assert.equal(satellitePlatformStatus("Sentinel-1C", "en").status, "operational");
  assert.equal(satellitePlatformStatus("Sentinel-1D", "en").status, "operational");
});

test("Every platform offered by the reviewed optical schemas has explicit status metadata", () => {
  for (const platform of [
    "sentinel_2a", "sentinel_2b", "sentinel_2c", "sentinel_3a", "sentinel_3b",
    "landsat_4", "landsat_5", "landsat_7", "landsat_8", "landsat_9",
  ]) {
    assert.notEqual(satellitePlatformStatus(platform, "en").status, "unknown", platform);
  }
});

test("Optical platform status recognizes schema values and localizes status copy", () => {
  assert.equal(satellitePlatformStatus("sentinel_2c", "en").status, "operational");
  assert.equal(satellitePlatformStatus("landsat_7", "zh-CN").status, "retired");
  assert.equal(satellitePlatformStatus("Landsat 9 OLI-2/TIRS-2", "ja").status, "operational");
  assert.equal(satellitePlatformStatus("Sentinel-3A", "en").status, "operational");
  assert.equal(satellitePlatformStatus("Sentinel-3A", "en").period, "2016-02 ~ present");
  assert.equal(satellitePlatformStatus("Sentinel-3A", "zh-CN").period, "2016-02 ~ 至今");
  assert.equal(satellitePlatformStatus("Sentinel-3A", "ja").period, "2016-02 ~ 現在");
  assert.equal(satellitePlatformStatus("Sentinel-1D", "ja").period, "2025-11 ~ 現在");
  assert.match(satellitePlatformStatus("Sentinel-1D", "ja").statusLabel, /運用中/);
  assert.equal(satellitePlatformStatus("future-platform", "en").status, "unknown");
  assert.equal(
    translate("en", "mapWorkbench.conditions.satelliteStatusOperational"),
    "Operational",
  );
});
