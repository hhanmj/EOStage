import assert from "node:assert/strict";
import test from "node:test";
import { normalizeTaskProviderLabel, taskDataChannelLabel } from "./downloadFilterLogic.ts";
import { getCurrentLocale, setCurrentLocale } from "../../i18n/index.ts";

test("frozen DEM source providers have distinct reviewed channel labels", () => {
  assert.equal(normalizeTaskProviderLabel("COPERNICUS_AWS"), "Copernicus AWS 公开 COG");
  assert.equal(normalizeTaskProviderLabel("OPENTOPOGRAPHY"), "OpenTopography API");
  assert.equal(normalizeTaskProviderLabel("FABDEM_PUBLIC"), "FABDEM 公开数据");
  assert.equal(normalizeTaskProviderLabel("GEM15_PUBLIC"), "GEM-15 公开数据");
  assert.equal(normalizeTaskProviderLabel("NISAR_DEM_ASF"), "NASA ASF NISAR DEM");
  assert.equal(taskDataChannelLabel("asf.nasa.earthdata"), "NASA ASF DAAC / Earthdata");
  assert.equal(taskDataChannelLabel("microsoft.planetary-computer"), "Microsoft Planetary Computer");
});

test("unknown and routing aliases fail closed to the unknown-channel label", () => {
  for (const value of [undefined, "", "compat.dem", "FUTUTE_PROVIDER"]) {
    assert.equal(taskDataChannelLabel(value), "未知渠道");
  }
});

test("unknown channel label is localized in en and ja", () => {
  const previous = getCurrentLocale();
  try {
    setCurrentLocale("en");
    assert.equal(taskDataChannelLabel("FUTURE_PROVIDER"), "Unknown channel");
    setCurrentLocale("ja");
    assert.equal(taskDataChannelLabel("FUTURE_PROVIDER"), "不明なチャネル");
  } finally {
    setCurrentLocale(previous);
  }
});

test("the merged compat DEM label is no longer used as a data channel", () => {
  assert.notEqual(
    normalizeTaskProviderLabel("compat.dem"),
    "Copernicus / OpenTopography",
  );
});
