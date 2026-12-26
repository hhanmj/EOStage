import test from "node:test";
import assert from "node:assert/strict";

import { buildCatalogItems } from "./dataSourceCatalogLogic.ts";
import {
  DEFAULT_SCIENTIFIC_FACET_FILTERS,
  MAX_COMPARE_SOURCES,
  clearPinnedSources,
  countActiveScientificFacets,
  filterByScientificFacets,
  formatVerticalDatumBadge,
  getPinnedSourceIds,
  getSourceScientificProfile,
  inferVerticalDatum,
  sortCatalogItemsWithPinned,
  toggleCompareCandidateId,
  togglePinnedSourceId,
} from "./dataSourceCatalogFacets.ts";

function installMemoryStorage() {
  const store = new Map<string, string>();
  const storage = {
    getItem: (key: string) => (store.has(key) ? store.get(key)! : null),
    setItem: (key: string, val: string) => {
      store.set(key, String(val));
    },
    removeItem: (key: string) => {
      store.delete(key);
    },
    clear: () => store.clear(),
  };
  (globalThis as any).window = { localStorage: storage };
  (globalThis as any).localStorage = storage;
  return store;
}

test("vertical datum inference & trilingual formatting for key DEM sources", () => {
  const items = buildCatalogItems();
  const byId = new Map(items.map((i) => [i.resourceId, i]));

  const nisarDem = byId.get("dem.nisar-dem.v1");
  const cop30 = byId.get("dem.cop30.v1");
  const srtm = byId.get("dem.srtm-gl1.v1");
  assert.ok(nisarDem && cop30 && srtm);

  assert.equal(inferVerticalDatum(nisarDem), "wgs84_ellipsoid");
  assert.equal(formatVerticalDatumBadge("wgs84_ellipsoid", "zh-CN"), "WGS84 椭球高");
  assert.equal(formatVerticalDatumBadge("wgs84_ellipsoid", "en"), "WGS84 Ellipsoid");
  assert.equal(formatVerticalDatumBadge("wgs84_ellipsoid", "ja"), "WGS84 楕円体高");

  assert.equal(inferVerticalDatum(cop30), "egm2008");
  assert.equal(formatVerticalDatumBadge("egm2008", "zh-CN"), "EGM2008");

  assert.equal(inferVerticalDatum(srtm), "egm96");
  assert.equal(formatVerticalDatumBadge("egm96", "en"), "EGM96");

  const profile = getSourceScientificProfile(cop30);
  assert.equal(profile.verticalDatum, "egm2008");
  assert.equal(profile.resolutionTier, "10m_30m");
  assert.equal(profile.sensorFamily, "dem_altimetry");
});

test("filterByScientificFacets filters by vertical datum, resolution, license, sensor family, and pinnedOnly", () => {
  const items = buildCatalogItems();
  const emptyPins = new Set<string>();

  const ellipsoidOnly = filterByScientificFacets(
    items,
    { ...DEFAULT_SCIENTIFIC_FACET_FILTERS, verticalDatum: "wgs84_ellipsoid" },
    emptyPins,
  );
  assert.ok(ellipsoidOnly.some((i) => i.resourceId === "dem.nisar-dem.v1"));
  assert.ok(ellipsoidOnly.every((i) => inferVerticalDatum(i) === "wgs84_ellipsoid"));

  const egm2008Only = filterByScientificFacets(
    items,
    { ...DEFAULT_SCIENTIFIC_FACET_FILTERS, verticalDatum: "egm2008" },
    emptyPins,
  );
  assert.ok(egm2008Only.some((i) => i.resourceId === "dem.cop30.v1"));
  assert.ok(!egm2008Only.some((i) => i.resourceId === "dem.srtm-gl1.v1"));

  const activeCount = countActiveScientificFacets({
    verticalDatum: "egm2008",
    resolutionTier: "10m_30m",
    licenseTier: "open_free",
    sensorFamily: "all",
  });
  assert.equal(activeCount, 3);

  const pinnedOnly = filterByScientificFacets(
    items,
    { ...DEFAULT_SCIENTIFIC_FACET_FILTERS, pinnedOnly: true },
    new Set(["dem.cop30.v1"]),
  );
  assert.deepEqual(
    pinnedOnly.map((i) => i.resourceId),
    ["dem.cop30.v1"],
  );
});

test("pin persistence and pinned-first sorting work cleanly", () => {
  installMemoryStorage();
  clearPinnedSources();
  assert.deepEqual(getPinnedSourceIds(), []);

  const after1 = togglePinnedSourceId("dem.cop30.v1");
  assert.deepEqual(after1, ["dem.cop30.v1"]);
  const after2 = togglePinnedSourceId("science.sentinel-2.l2a.v1");
  assert.deepEqual(after2, ["science.sentinel-2.l2a.v1", "dem.cop30.v1"]);

  const items = buildCatalogItems();
  const sorted = sortCatalogItemsWithPinned(items, after2);
  assert.equal(sorted[0].resourceId, "science.sentinel-2.l2a.v1");
  assert.equal(sorted[1].resourceId, "dem.cop30.v1");

  const afterRemove = togglePinnedSourceId("dem.cop30.v1");
  assert.deepEqual(afterRemove, ["science.sentinel-2.l2a.v1"]);
  clearPinnedSources();
  assert.deepEqual(getPinnedSourceIds(), []);
});

test("zero locale drift across zh-CN, en, and ja for all catalog items + explicit datum/sensor/resolution invariants", () => {
  const zh = buildCatalogItems(undefined, undefined, "zh-CN");
  const en = buildCatalogItems(undefined, undefined, "en");
  const ja = buildCatalogItems(undefined, undefined, "ja");
  assert.equal(zh.length, en.length);
  assert.equal(zh.length, ja.length);

  for (let i = 0; i < zh.length; i += 1) {
    const pZh = getSourceScientificProfile(zh[i]);
    const pEn = getSourceScientificProfile(en[i]);
    const pJa = getSourceScientificProfile(ja[i]);
    assert.deepEqual(
      pEn,
      pZh,
      `en profile drifted from zh-CN for ${zh[i].resourceId}`,
    );
    assert.deepEqual(
      pJa,
      pZh,
      `ja profile drifted from zh-CN for ${zh[i].resourceId}`,
    );
  }

  for (const list of [zh, en, ja]) {
    const byId = new Map(list.map((item) => [item.resourceId, item]));

    // Explicit vertical datum invariants
    assert.equal(inferVerticalDatum(byId.get("dem.aw3d30.v1")!), "egm96");
    assert.equal(inferVerticalDatum(byId.get("dem.aw3d30-ellipsoidal.v1")!), "wgs84_ellipsoid");
    assert.equal(inferVerticalDatum(byId.get("science.gee.gem-15.v1")!), "egm96");
    assert.equal(inferVerticalDatum(byId.get("science.opera.rtc-s1.v1")!), null);
    assert.equal(inferVerticalDatum(byId.get("science.gebco.bathymetry-2026.v1")!), null);

    // Explicit sensor family invariants
    assert.equal(getSourceScientificProfile(byId.get("science.gee.dem-glo30.v1")!).sensorFamily, "dem_altimetry");
    assert.equal(getSourceScientificProfile(byId.get("science.gee.nasadem.v1")!).sensorFamily, "dem_altimetry");
    assert.equal(getSourceScientificProfile(byId.get("science.gee.gem-15.v1")!).sensorFamily, "dem_altimetry");
    assert.equal(getSourceScientificProfile(byId.get("science.isro.eos04.sm.v1")!).sensorFamily, "sar");
    for (const opticalId of [
      "science.esa.worldcover.v1",
      "science.jrc.gsw.v1",
      "science.modis.ndvi.v1",
      "science.whu.clcd.v1",
      "science.nasa.ecostress.l2t.v1",
      "auxiliary.xyz-tiles.v1",
    ]) {
      assert.equal(
        getSourceScientificProfile(byId.get(opticalId)!).sensorFamily,
        "optical",
        `expected ${opticalId} to classify as optical`,
      );
    }

    // Explicit resolution tier invariants
    assert.equal(getSourceScientificProfile(byId.get("science.jrc.gsw.v1")!).resolutionTier, "10m_30m");
    assert.equal(getSourceScientificProfile(byId.get("science.opera.disp-s1.v1")!).resolutionTier, "10m_30m");
    assert.equal(getSourceScientificProfile(byId.get("science.aws.sentinel-1-grd.v1")!).resolutionTier, "sub_10m");
    assert.equal(getSourceScientificProfile(byId.get("science.alos-2.palsar-2.scansar-l1.1.v1")!).resolutionTier, "30m_250m");
    assert.equal(getSourceScientificProfile(byId.get("science.isro.eos04.mrs-l2b.v1")!).resolutionTier, "10m_30m");
  }
});

test("pinned sources storage handles corrupted JSON, non-arrays, mixed arrays, over-cap eviction, and QuotaExceededError", () => {
  const store = installMemoryStorage();
  const key = "eostage.dataCatalog.pinnedSources.v1";

  // Corrupted JSON
  store.set(key, "{bad");
  assert.deepEqual(getPinnedSourceIds(), []);

  // Non-array JSON values
  for (const nonArray of ["{}", "42", "null", "\"dem.cop30.v1\""]) {
    store.set(key, nonArray);
    assert.deepEqual(getPinnedSourceIds(), []);
  }

  // Mixed array with non-strings, blanks, and duplicates
  store.set(key, JSON.stringify([null, 123, "  ", "dem.cop30.v1", "dem.cop30.v1", " dem.srtm-gl1.v1 "]));
  assert.deepEqual(getPinnedSourceIds(), ["dem.cop30.v1", "dem.srtm-gl1.v1"]);

  // Over-cap array truncated to MAX_PINNED_SOURCES (16)
  const overCap = Array.from({ length: 24 }, (_, idx) => `src.${idx}`);
  store.set(key, JSON.stringify(overCap));
  const readCapped = getPinnedSourceIds();
  assert.equal(readCapped.length, 16);
  assert.equal(readCapped[0], "src.0");
  assert.equal(readCapped[15], "src.15");

  // Adding a new pin evicts oldest beyond cap
  const afterPush = togglePinnedSourceId("src.new");
  assert.equal(afterPush.length, 16);
  assert.equal(afterPush[0], "src.new");
  assert.ok(!afterPush.includes("src.15"));

  // QuotaExceededError on setItem does not throw
  const throwingStorage = {
    getItem: (k: string) => (store.has(k) ? store.get(k)! : null),
    setItem: () => {
      const err = new Error("QuotaExceededError");
      err.name = "QuotaExceededError";
      throw err;
    },
    removeItem: (k: string) => store.delete(k),
    clear: () => store.clear(),
  };
  (globalThis as any).window = { localStorage: throwingStorage };
  (globalThis as any).localStorage = throwingStorage;
  assert.doesNotThrow(() => {
    const res = togglePinnedSourceId("dem.nisar-dem.v1");
    assert.equal(res[0], "dem.nisar-dem.v1");
  });
});

test("toggleCompareCandidateId caps at 4 and toggles cleanly", () => {
  let ids: string[] = [];
  ids = toggleCompareCandidateId(ids, "a");
  ids = toggleCompareCandidateId(ids, "b");
  ids = toggleCompareCandidateId(ids, "c");
  ids = toggleCompareCandidateId(ids, "d");
  assert.equal(ids.length, MAX_COMPARE_SOURCES);

  // 5th item ignored
  ids = toggleCompareCandidateId(ids, "e");
  assert.deepEqual(ids, ["a", "b", "c", "d"]);

  // removing an existing item works
  ids = toggleCompareCandidateId(ids, "b");
  assert.deepEqual(ids, ["a", "c", "d"]);
});
