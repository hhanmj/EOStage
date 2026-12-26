import test from "node:test";
import assert from "node:assert/strict";

import {
  expandRemoteSensingQuery,
  matchesRemoteSensingQuery,
} from "./remoteSensingSynonyms.ts";

test("expands and matches bilingual remote sensing synonyms", () => {
  const demExpanded = expandRemoteSensingQuery("高程");
  assert.ok(demExpanded.includes("dem"));
  assert.ok(demExpanded.includes("elevation"));
  assert.ok(demExpanded.includes("標高"));

  assert.equal(matchesRemoteSensingQuery("Copernicus DEM GLO-30", "高程"), true);
  assert.equal(matchesRemoteSensingQuery("Copernicus DEM GLO-30", "elevation"), true);
  assert.equal(matchesRemoteSensingQuery("Copernicus DEM GLO-30", "標高"), true);

  assert.equal(matchesRemoteSensingQuery("OPERA DISP-S1 InSAR", "沉降"), true);
  assert.equal(matchesRemoteSensingQuery("OPERA DISP-S1 InSAR", "subsidence"), true);

  assert.equal(matchesRemoteSensingQuery("SWOT L2 HR River & Lake", "水位"), true);
  assert.equal(matchesRemoteSensingQuery("SWOT L2 HR River & Lake", "hydrology"), true);

  assert.equal(matchesRemoteSensingQuery("Sentinel-2 L2A Multispectral", "植被"), true);
  assert.equal(matchesRemoteSensingQuery("Sentinel-2 L2A Multispectral", "ndvi"), true);

  assert.equal(matchesRemoteSensingQuery("Sentinel-1 Precise Orbit POEORB", "精轨"), true);
  assert.equal(matchesRemoteSensingQuery("GACOS Tropospheric Delay", "大气"), true);
  assert.equal(matchesRemoteSensingQuery("EOS-04 C-Band SAR Soil Moisture", "土壤湿度"), true);
});

test("does not false-match unrelated queries", () => {
  assert.equal(matchesRemoteSensingQuery("Sentinel-1 IW SLC", "不存在的指令xyz999"), false);
  assert.equal(matchesRemoteSensingQuery("Copernicus DEM GLO-30", "soil moisture"), false);
});
