import assert from "node:assert/strict";
import test from "node:test";

import {
  LANDSAT_ARCHIVE_SCENE_COUNT_METRIC,
  LANDSAT_AVAILABILITY_SATELLITES,
  aggregateAnnualArchiveCounts,
  buildStackedBarLineChartData,
  formatLandsatAvailabilityCsv,
  isSatelliteActiveInYear,
  planAnnualAvailabilityCells,
  validateLandsatAvailabilityRequest,
} from "./landsatAvailability.ts";
import {
  LANDSAT_C2_L2_PROVIDER_ID,
  MPC_LANDSAT_COLLECTION_ID,
  MPC_LANDSAT_PROVIDER_ID,
} from "./landsatCatalog.ts";

const sampleAoi = {
  type: "Polygon",
  coordinates: [[[114.0, 30.0], [115.0, 30.0], [115.0, 31.0], [114.0, 31.0], [114.0, 30.0]]],
};

test("defaults to zero-account Microsoft Planetary Computer and preserves inclusive end date", () => {
  const validated = validateLandsatAvailabilityRequest({
    aoiGeojson: sampleAoi,
    startDate: "2023-06-15",
    endDate: "2024-02-29",
    satellites: ["landsat_9", "landsat_8"],
    maxCloudCover: 20,
  });

  assert.equal(validated.ok, true);
  if (!validated.ok) return;

  assert.equal(validated.providerId, MPC_LANDSAT_PROVIDER_ID);
  assert.deepEqual(validated.collectionIds, [MPC_LANDSAT_COLLECTION_ID]);
  assert.deepEqual(validated.satellites, ["landsat_8", "landsat_9"]);

  const cells = planAnnualAvailabilityCells(validated);
  assert.equal(cells.length, 4);
  assert.equal(cells[0].startUtc, "2023-06-15T00:00:00Z");
  assert.equal(cells[0].endUtc, "2023-12-31T23:59:59Z");
  assert.equal(cells[2].startUtc, "2024-01-01T00:00:00Z");
  assert.equal(cells[2].endUtc, "2024-02-29T23:59:59Z");
  assert.equal(cells.every((cell) => !cell.pruned), true);
});

test("prunes impossible (year, satellite) pairs across multi-decade mission windows", () => {
  const validated = validateLandsatAvailabilityRequest({
    aoiGeojson: sampleAoi,
    source: LANDSAT_C2_L2_PROVIDER_ID,
    hasUsgsCredentials: true,
    startDate: "1985-01-01",
    endDate: "2024-12-31",
    satellites: [...LANDSAT_AVAILABILITY_SATELLITES],
    maxCloudCover: null,
  });

  assert.equal(validated.ok, true);
  if (!validated.ok) return;

  assert.equal(validated.providerId, LANDSAT_C2_L2_PROVIDER_ID);
  assert.deepEqual(validated.collectionIds, [
    "landsat_tm_c2_l2",
    "landsat_etm_c2_l2",
    "landsat_ot_c2_l2",
  ]);

  const cells = planAnnualAvailabilityCells(validated);
  assert.equal(cells.length, 40 * 5);

  const activeCells = cells.filter((cell) => !cell.pruned);
  const prunedCells = cells.filter((cell) => cell.pruned);
  assert.equal(isSatelliteActiveInYear("landsat_8", 2012), false);
  assert.equal(isSatelliteActiveInYear("landsat_8", 2013), true);
  assert.equal(isSatelliteActiveInYear("landsat_9", 2020), false);
  assert.equal(isSatelliteActiveInYear("landsat_9", 2021), true);
  assert.equal(isSatelliteActiveInYear("landsat_4", 1994), false);
  assert.ok(prunedCells.length > activeCells.length);
});

test("rejects clear_observations without GEE account and never approximates from cloud cover", () => {
  const rejected = validateLandsatAvailabilityRequest({
    aoiGeojson: sampleAoi,
    mode: "clear_observations",
    startDate: "2020-01-01",
    endDate: "2024-12-31",
    satellites: ["landsat_8", "landsat_9"],
    hasGeeAccount: false,
  });

  assert.equal(rejected.ok, false);
  if (rejected.ok) return;
  assert.equal(rejected.code, "GEE_ACCOUNT_REQUIRED_NO_APPROXIMATION");
  assert.equal(rejected.requiredAccount, "gee");
});

test("rejects missing USGS credentials when usgs.eros.m2m is explicitly requested", () => {
  const rejected = validateLandsatAvailabilityRequest({
    aoiGeojson: sampleAoi,
    source: LANDSAT_C2_L2_PROVIDER_ID,
    hasUsgsCredentials: false,
    startDate: "2020-01-01",
    endDate: "2024-12-31",
    satellites: ["landsat_8"],
  });

  assert.equal(rejected.ok, false);
  if (rejected.ok) return;
  assert.equal(rejected.code, "USGS_CREDENTIALS_REQUIRED");
  assert.equal(rejected.requiredAccount, "usgs_m2m");
});

test("rejects invalid dates, oversized span, missing AOI, and invalid cloud cover before querying", () => {
  const missingAoi = validateLandsatAvailabilityRequest({
    aoiGeojson: null,
    startDate: "2020-01-01",
    endDate: "2024-12-31",
    satellites: ["landsat_8"],
  });
  assert.equal(missingAoi.ok, false);
  if (!missingAoi.ok) assert.equal(missingAoi.code, "MISSING_WORKING_AOI");

  const invalidLeap = validateLandsatAvailabilityRequest({
    aoiGeojson: sampleAoi,
    startDate: "2023-02-29",
    endDate: "2024-01-01",
    satellites: ["landsat_8"],
  });
  assert.equal(invalidLeap.ok, false);
  if (!invalidLeap.ok) assert.equal(invalidLeap.code, "INVALID_DATE_RANGE");

  const tooLarge = validateLandsatAvailabilityRequest({
    aoiGeojson: sampleAoi,
    startDate: "1972-01-01",
    endDate: "2026-12-31",
    satellites: ["landsat_8"],
  });
  assert.equal(tooLarge.ok, false);
  if (!tooLarge.ok) assert.equal(tooLarge.code, "DATE_RANGE_TOO_LARGE");

  const badCloud = validateLandsatAvailabilityRequest({
    aoiGeojson: sampleAoi,
    startDate: "2020-01-01",
    endDate: "2024-12-31",
    satellites: ["landsat_8"],
    maxCloudCover: 120,
  });
  assert.equal(badCloud.ok, false);
  if (!badCloud.ok) assert.equal(badCloud.code, "INVALID_CLOUD_COVER");
});

test("aggregates yearly stacked counts, handles empty years, and exports metadata-rich CSV", () => {
  const validated = validateLandsatAvailabilityRequest({
    aoiGeojson: sampleAoi,
    startDate: "2020-01-01",
    endDate: "2022-12-31",
    satellites: ["landsat_8", "landsat_9"],
    maxCloudCover: 30,
  });
  assert.equal(validated.ok, true);
  if (!validated.ok) return;

  const result = aggregateAnnualArchiveCounts(validated, [
    { year: 2020, satellite: "landsat_8", count: 14 },
    { year: 2020, satellite: "landsat_9", count: 0, pruned: true },
    { year: 2021, satellite: "landsat_8", count: 0 },
    { year: 2021, satellite: "landsat_9", count: 0 },
    { year: 2022, satellite: "landsat_8", count: 18 },
    { year: 2022, satellite: "landsat_9", count: 16 },
  ]);

  assert.equal(result.metric, LANDSAT_ARCHIVE_SCENE_COUNT_METRIC);
  assert.equal(result.isDerivedStatistics, true);
  assert.equal(result.isClearObservationCount, false);
  assert.equal(result.summary.totalScenes, 48);
  assert.equal(result.summary.activeYears, 2);
  assert.equal(result.summary.peakYear, 2022);
  assert.equal(result.summary.peakYearScenes, 34);
  assert.deepEqual(result.summary.zeroSceneYears, [2021]);
  assert.equal(result.summary.queriedCellCount, 5);
  assert.equal(result.summary.prunedCellCount, 1);

  const chart = buildStackedBarLineChartData(result);
  assert.equal(chart.length, 3);
  assert.equal(chart[2].total, 34);
  assert.deepEqual(chart[2].stacks, [
    { satellite: "landsat_8", count: 18 },
    { satellite: "landsat_9", count: 16 },
  ]);

  const csv = formatLandsatAvailabilityCsv(result, "2026-12-05T07:00:00Z");
  assert.match(csv, /^# metric: archive_scene_count/m);
  assert.match(csv, /^# is_clear_observation_count: false/m);
  assert.match(csv, /^# date_range_inclusive: 2020-01-01\.\.2022-12-31/m);
  assert.match(csv, /^# cloud_cover_filter: <=30%/m);
  assert.match(csv, /^year,landsat_4,landsat_5,landsat_7,landsat_8,landsat_9,total_archive_scenes$/m);
  assert.match(csv, /^2020,0,0,0,14,0,14$/m);
  assert.match(csv, /^2021,0,0,0,0,0,0$/m);
  assert.match(csv, /^2022,0,0,0,18,16,34$/m);
});

test("handles completely empty archive result cleanly with null peakYear", () => {
  const validated = validateLandsatAvailabilityRequest({
    aoiGeojson: sampleAoi,
    startDate: "2024-01-01",
    endDate: "2024-12-31",
    satellites: ["landsat_8"],
  });
  assert.equal(validated.ok, true);
  if (!validated.ok) return;

  const result = aggregateAnnualArchiveCounts(validated, [
    { year: 2024, satellite: "landsat_8", count: 0 },
  ]);
  assert.equal(result.summary.totalScenes, 0);
  assert.equal(result.summary.activeYears, 0);
  assert.equal(result.summary.peakYear, null);
  assert.deepEqual(result.summary.zeroSceneYears, [2024]);
});
