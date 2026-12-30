import test from "node:test";
import assert from "node:assert/strict";
import {
  buildGeeSelectionExport,
  computeExclusiveEndDate,
  type GeeSelectionExportInput,
} from "./geeCodeExport.ts";

const BASE_INPUT: GeeSelectionExportInput = {
  datasetId: "COPERNICUS/S2_SR_HARMONIZED",
  bbox: [114.1, 30.4, 114.6, 30.8],
  startDate: "2024-02-01",
  endDate: "2024-02-29",
  maxCloudPct: 20,
  cloudProperty: "CLOUDY_PIXEL_PERCENTAGE",
  selectedSceneIds: [
    "20240205T025911_20240205T030412_T50RKU",
    "20240215T025819_20240215T030300_T50RKU",
    "20240205T025911_20240205T030412_T50RKU",
  ],
  bands: ["B4", "B3", "B2", "SCL"],
  scaleMeters: 10,
  projectId: "eostage-demo-proj",
  exportedAtUtc: "2026-12-10T00:00:00.000Z",
};

test("computeExclusiveEndDate advances inclusive dates across leap day and year boundary", () => {
  assert.equal(computeExclusiveEndDate("2024-02-29"), "2024-03-01");
  assert.equal(computeExclusiveEndDate("2025-12-31"), "2026-01-01");
  assert.throws(() => computeExclusiveEndDate("2025-02-29"), /Invalid calendar date/);
});

test("buildGeeSelectionExport generates valid GEE Python snippet with deduplicated inList and inclusive end date", () => {
  const artifact = buildGeeSelectionExport(BASE_INPUT, "gee_python");
  assert.equal(artifact.format, "gee_python");
  assert.equal(artifact.filename, "eostage-copernicus-s2-sr-harmonized-2024-02-01_2024-02-29.py");
  assert.equal(artifact.sceneCount, 2);
  assert.match(artifact.content, /ee\.Initialize\(project="eostage-demo-proj"\)/);
  assert.match(artifact.content, /\.filterDate\("2024-02-01", "2024-03-01"\)/);
  assert.match(artifact.content, /ee\.Filter\.lte\("CLOUDY_PIXEL_PERCENTAGE", 20\)/);
  assert.match(
    artifact.content,
    /ee\.Filter\.inList\("system:index", \["20240205T025911_20240205T030412_T50RKU","20240215T025819_20240215T030300_T50RKU"\]\)/
  );
  assert.match(artifact.content, /\.select\(\["B4","B3","B2","SCL"\]\)/);
});

test("buildGeeSelectionExport generates GEE JavaScript snippet with polygon AOI when provided", () => {
  const artifact = buildGeeSelectionExport(
    {
      ...BASE_INPUT,
      selectedSceneIds: [],
      aoiGeoJson: {
        type: "Polygon",
        coordinates: [
          [
            [114.1, 30.4],
            [114.6, 30.4],
            [114.6, 30.8],
            [114.1, 30.8],
            [114.1, 30.4],
          ],
        ],
      },
    },
    "gee_javascript"
  );
  assert.equal(artifact.sceneCount, 0);
  assert.match(artifact.content, /var aoi = ee\.Geometry\.Polygon\(/);
  assert.doesNotMatch(artifact.content, /inList/);
  assert.match(artifact.content, /Map\.addLayer\(collection\.median\(\)\.clip\(aoi\)/);
});

test("buildGeeSelectionExport generates RFC 4180 CSV with provenance metadata header", () => {
  const artifact = buildGeeSelectionExport(
    {
      ...BASE_INPUT,
      scenes: [
        {
          id: 'scene,with"quote',
          date: "2024-02-05",
          cloudPct: 3.5,
          tile: "50RKU",
          sensor: "S2A",
        },
      ],
      selectedSceneIds: [],
    },
    "csv"
  );
  assert.equal(artifact.sceneCount, 1);
  assert.match(artifact.content, /^# dataset_id=COPERNICUS\/S2_SR_HARMONIZED/m);
  assert.match(artifact.content, /^# exclusive_end_date=2024-03-01/m);
  assert.match(artifact.content, /"scene,with""quote",2024-02-05,3\.5,50RKU,S2A/);
});

test("buildGeeSelectionExport generates reproducible JSON manifest", () => {
  const artifact = buildGeeSelectionExport(BASE_INPUT, "json");
  const parsed = JSON.parse(artifact.content) as Record<string, unknown>;
  assert.equal(parsed.schema_version, "1.0");
  assert.equal(parsed.dataset_id, "COPERNICUS/S2_SR_HARMONIZED");
  assert.equal(parsed.exclusive_end_date, "2024-03-01");
  assert.equal(parsed.selected_scene_count, 2);
  assert.equal(parsed.exported_at_utc, "2026-12-10T00:00:00.000Z");
});

test("buildGeeSelectionExport safely quotes special characters and rejects invalid inputs", () => {
  const safe = buildGeeSelectionExport(
    {
      ...BASE_INPUT,
      projectId: 'proj"\n;import os',
      selectedSceneIds: ['id"\\nbreak'],
    },
    "gee_python"
  );
  assert.match(safe.content, /ee\.Initialize\(project="proj\\"\\n;import os"\)/);
  assert.throws(
    () => buildGeeSelectionExport({ ...BASE_INPUT, datasetId: "   " }, "gee_python"),
    /datasetId is required/
  );
  assert.throws(
    () => buildGeeSelectionExport({ ...BASE_INPUT, startDate: "2024-03-10" }, "gee_python"),
    /cannot be after endDate/
  );
  assert.throws(
    () => buildGeeSelectionExport({ ...BASE_INPUT, bbox: [120, 30, 110, 35] }, "gee_python"),
    /Invalid bbox bounds/
  );
});
