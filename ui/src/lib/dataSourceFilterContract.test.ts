import fs from "node:fs";
import assert from "node:assert/strict";
import test from "node:test";
import {
  DATA_SOURCE_FILTER_REGISTRY,
  buildEra5HourOptions,
  buildYearBoundOptions,
  getDataSourceFilterSpec,
  normalizePlatformSelection,
  selectedPlatforms,
  togglePlatformSelection,
} from "./dataSourceFilterContract.ts";

test("Platform selection treats empty/all as unrestricted and never permits an empty explicit subset", () => {
  const available = ["Sentinel-1A", "Sentinel-1B", "Sentinel-1C", "Sentinel-1D"];
  assert.deepEqual(selectedPlatforms([], available), available);
  assert.deepEqual(selectedPlatforms(available, available), available);
  assert.deepEqual(normalizePlatformSelection([], available), []);
  assert.deepEqual(normalizePlatformSelection(available, available), []);

  const withoutA = togglePlatformSelection([], available, "Sentinel-1A");
  assert.deepEqual(withoutA, available.slice(1));
  assert.deepEqual(
    togglePlatformSelection(withoutA, available, "Sentinel-1A"),
    [],
    "re-selecting every chip restores the unrestricted query",
  );

  let oneLeft = available.slice(0, 3);
  for (const platform of available.slice(1, 3)) {
    oneLeft = togglePlatformSelection(oneLeft, available, platform);
  }
  assert.deepEqual(oneLeft, ["Sentinel-1A"]);
  assert.deepEqual(togglePlatformSelection(oneLeft, available, "Sentinel-1A"), []);
  assert.deepEqual(selectedPlatforms([], available), available);
});

test("Platform selection ignores stale values and preserves available option order", () => {
  const available = ["landsat_8", "landsat_9"];
  assert.deepEqual(selectedPlatforms(["removed", "landsat_9"], available), ["landsat_9"]);
  assert.deepEqual(togglePlatformSelection(["landsat_9"], available, "landsat_8"), []);
  assert.deepEqual(togglePlatformSelection([], available, "landsat_8"), ["landsat_9"]);
});

test("ERA5 uses required AOI and date_or_utc_hour granularity", () => {
  const spec = getDataSourceFilterSpec("atmospheric.era5.reanalysis.v1");
  assert.equal(spec.aoiMode, "required");
  assert.equal(spec.timeMode, "date_or_utc_hour");
});

test("IGS GIM and DGFI-TUM EOT20 require no AOI and match true temporal granularity", () => {
  const igs = getDataSourceFilterSpec("ionospheric.igs.gim.v1");
  assert.equal(igs.aoiMode, "none");
  assert.equal(igs.timeMode, "single_date");

  const eot = getDataSourceFilterSpec("science.tum.eot20.v1");
  assert.equal(eot.aoiMode, "none");
  assert.equal(eot.timeMode, "none");
});

test("Static and non-temporal datasets hide fake start/end date pickers", () => {
  for (const id of [
    "science.esa.worldcover.v1",
    "science.jrc.gsw.v1",
    "science.overture.maps.v1",
    "geodesy.ngl.gnss.v1",
    "science.gebco.bathymetry-2026.v1",
    "science.noaa.etopo-2022.v1",
    "auxiliary.xyz-tiles.v1",
  ]) {
    const spec = getDataSourceFilterSpec(id);
    assert.equal(spec.timeMode, "none", `${id} must declare timeMode=none`);
    assert.equal(spec.aoiMode, "required", `${id} must declare aoiMode=required`);
  }

  const staticGee = getDataSourceFilterSpec("science.gee.catalog.v1", {
    isStaticGeeAsset: true,
  });
  assert.equal(staticGee.timeMode, "none");

  const localOrbit = getDataSourceFilterSpec("orbit.sentinel-1.poeorb.v1", {
    orbitSubMode: "local",
  });
  assert.equal(localOrbit.aoiMode, "none");
  assert.equal(localOrbit.timeMode, "none");
});

test("WHU CLCD uses year_range [1985, 2025]", () => {
  const spec = getDataSourceFilterSpec("science.whu.clcd.v1");
  assert.equal(spec.aoiMode, "required");
  assert.equal(spec.timeMode, "year_range");
  assert.deepEqual(spec.yearBounds, [1985, 2025]);
  const years = buildYearBoundOptions(1985, 2025);
  assert.equal(years.length, 41);
  assert.equal(years[0]?.value, "2025");
  assert.equal(years[years.length - 1]?.value, "1985");
});

test("Derived SAR interferograms expose track/frame filters and USGS earthquake exposes range filters", () => {
  for (const id of [
    "science.opera.disp-s1.v1",
    "science.comet.licsar.v1",
  ]) {
    const spec = getDataSourceFilterSpec(id);
    assert.equal(spec.timeMode, "range");
    assert.equal(spec.supportsTrack, true);
    assert.equal(spec.supportsFrame, true);
    assert.equal(spec.supportsTrackFrame, true);
    if (id === "science.comet.licsar.v1") {
      assert.equal(spec.supportsLicsarProductType, true);
    } else {
      assert.equal(spec.supportsLicsarProductType, undefined);
    }
  }
  const aria = getDataSourceFilterSpec("science.aria.s1-gunw.v1");
  assert.equal(aria.timeMode, "range");
  assert.equal(aria.supportsTrack, true);
  assert.equal(aria.supportsFrame, false);
  assert.equal(aria.supportsTrackFrame, false);

  const eq = getDataSourceFilterSpec("event.usgs.earthquake.v1");
  assert.equal(eq.timeMode, "range");
  assert.equal(eq.supportsEarthquakeRange, true);
});

test("SAR/Optical temporal sources and GACOS discrete dates preserve expected modes", () => {
  for (const id of [
    "science.sentinel-1.standard.v1",
    "science.sentinel-2.l2a.v1",
    "science.usgs.declass.v1",
    "science.dlr.enmap.l2a.v1",
    "science.isro.eos04.mrs-l2b.v1",
    "science.isro.resourcesat.liss4.v1",
    "science.isro.irs1a.liss.v1",
    "science.isro.eos04.sm.v1",
    "science.opera.rtc-s1.v1",
    "science.mpc.sentinel-1-rtc.v1",
  ]) {
    const spec = getDataSourceFilterSpec(id);
    assert.equal(spec.aoiMode, "required");
    assert.equal(spec.timeMode, "range");
  }

  const operaRtc = getDataSourceFilterSpec("science.opera.rtc-s1.v1");
  assert.equal(operaRtc.supportsTrackFrame, true);

  const mpcS1Rtc = getDataSourceFilterSpec("science.mpc.sentinel-1-rtc.v1");
  assert.equal(mpcS1Rtc.supportsTrack, true);
  assert.equal(mpcS1Rtc.supportsFrame, false);
  assert.equal(mpcS1Rtc.supportsTrackFrame, false);

  const s1 = getDataSourceFilterSpec("sar.sentinel-1.slc.v1");
  assert.equal(s1.aoiMode, "required");
  assert.equal(s1.timeMode, "range");

  const gacos = getDataSourceFilterSpec("atmospheric.gacos.ztd.v1");
  assert.equal(gacos.aoiMode, "required");
  assert.equal(gacos.timeMode, "discrete_dates");

  const noaa = getDataSourceFilterSpec("science.noaa.aws-weather.v1");
  assert.equal(noaa.aoiMode, "optional");
  assert.equal(noaa.timeMode, "range");

  const hours = buildEra5HourOptions();
  assert.equal(hours.length, 24);
  assert.equal(hours[0]?.value, "00");
  assert.equal(hours[23]?.value, "23");
});

test("Every catalog resource ID is explicitly registered and unknown IDs fail closed", () => {
  const catalogRaw = JSON.parse(
    fs.readFileSync(new URL("./dataSourceCatalogRegistry.json", import.meta.url), "utf8"),
  ) as Record<string, unknown>;
  const catalogIds = Object.keys(catalogRaw);
  assert.ok(catalogIds.length >= 68);
  for (const id of catalogIds) {
    assert.ok(
      Object.prototype.hasOwnProperty.call(DATA_SOURCE_FILTER_REGISTRY, id),
      `${id} must be explicitly registered in DATA_SOURCE_FILTER_REGISTRY`,
    );
    const spec = getDataSourceFilterSpec(id);
    assert.notEqual(spec.unregistered, true, `${id} must not be marked unregistered`);
  }

  const unknown = getDataSourceFilterSpec("science.unknown.future.v1");
  assert.equal(unknown.unregistered, true);
  assert.equal(unknown.aoiMode, "required");
  assert.equal(unknown.timeMode, "none");

  const unknownStaticGee = getDataSourceFilterSpec("science.gee.unknown.v1", {
    isStaticGeeAsset: true,
  });
  assert.equal(unknownStaticGee.unregistered, true);
  assert.equal(unknownStaticGee.timeMode, "none");

  for (const protoKey of ["constructor", "__proto__", "toString", ""]) {
    const protoSpec = getDataSourceFilterSpec(protoKey);
    assert.equal(protoSpec.unregistered, true, `${protoKey} must fail closed`);
    assert.equal(protoSpec.timeMode, "none");
  }

  const gemSpec = getDataSourceFilterSpec("geodesy.gem.active-faults.v1");
  assert.notEqual(gemSpec.unregistered, true);
  assert.equal(gemSpec.aoiMode, "required");
  assert.equal(gemSpec.timeMode, "none");
});

test("SWOT L2 HR hydrology declares its domain-specific subproduct, cycle/pass and continent filters", () => {
  const spec = getDataSourceFilterSpec("science.swot.l2-hr.hydrology.v1");
  assert.equal(spec.aoiMode, "required");
  assert.equal(spec.timeMode, "range");
  assert.equal(spec.supportsTrack, false);
  assert.equal(spec.supportsSwotSubproduct, true);
  assert.equal(spec.supportsSwotCyclePass, true);
  assert.equal(spec.supportsSwotContinent, true);
  assert.equal(spec.unregistered, undefined);
  const alias = getDataSourceFilterSpec("swot_l2_hydrology");
  assert.deepEqual(alias, spec);
});
