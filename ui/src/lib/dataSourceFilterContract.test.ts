import test from "node:test";
import assert from "node:assert/strict";
import {
  NON_TEMPORAL_RESOURCE_IDS,
  resolveDataSourceFilterContract,
  sourceUsesTimeRange,
} from "./dataSourceFilterContract.ts";

test("static and non-temporal datasets declare timeMode none and disable time range", () => {
  for (const id of [
    "science.jrc.gsw.v1",
    "science.esa.worldcover.v1",
    "science.alos.palsar-mosaic.v1",
    "science.tum.eot20.v1",
    "science.gebco.bathymetry-2026.v1",
    "science.noaa.etopo-2022.v1",
    "science.overture.maps.v1",
    "geodesy.ngl.gnss.v1",
    "auxiliary.xyz-tiles.v1",
    "dem.cop30.v1",
  ]) {
    const contract = resolveDataSourceFilterContract(id);
    assert.strictEqual(contract.timeMode, "none", `expected timeMode=none for ${id}`);
    assert.strictEqual(sourceUsesTimeRange(id), false, `expected sourceUsesTimeRange=false for ${id}`);
  }
  assert.strictEqual(NON_TEMPORAL_RESOURCE_IDS.has("science.jrc.gsw.v1"), true);
});

test("dynamic datasets and dynamic GEE assets keep timeMode range while static GEE / local orbit hide it", () => {
  for (const id of [
    "science.sentinel-1.standard.v1",
    "science.sentinel-2.l2a.v1",
    "science.usgs.declass.v1",
    "science.dlr.enmap.l2a.v1",
    "science.whu.clcd.v1",
    "event.usgs.earthquake.v1",
  ]) {
    assert.strictEqual(resolveDataSourceFilterContract(id).timeMode, "range");
    assert.strictEqual(sourceUsesTimeRange(id), true);
  }

  assert.strictEqual(sourceUsesTimeRange("science.gee.catalog.v1", { isStaticGeeAsset: false }), true);
  assert.strictEqual(sourceUsesTimeRange("science.gee.catalog.v1", { isStaticGeeAsset: true }), false);
  assert.strictEqual(sourceUsesTimeRange("orbit.sentinel-1.poeorb.v1", { orbitSubMode: "remote" }), true);
  assert.strictEqual(sourceUsesTimeRange("orbit.sentinel-1.poeorb.v1", { orbitSubMode: "local" }), false);
  assert.strictEqual(resolveDataSourceFilterContract("atmospheric.gacos.ztd.v1").timeMode, "discrete");
  assert.strictEqual(sourceUsesTimeRange("atmospheric.gacos.ztd.v1"), false);
});

test("global non-AOI contracts declare aoiMode none", () => {
  assert.strictEqual(resolveDataSourceFilterContract("orbit.nisar.oe.v1").aoiMode, "none");
  assert.strictEqual(resolveDataSourceFilterContract("orbit.copernicus.pod.v1").aoiMode, "none");
  assert.strictEqual(resolveDataSourceFilterContract("science.tum.eot20.v1").aoiMode, "none");
  assert.strictEqual(resolveDataSourceFilterContract("orbit.sentinel-1.poeorb.v1", { orbitSubMode: "local" }).aoiMode, "none");
  assert.strictEqual(resolveDataSourceFilterContract("science.jrc.gsw.v1").aoiMode, "required");
});
