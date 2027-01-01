import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  formatRuntimeInstallPathForDisplay,
  stripWindowsVerbatimPrefix,
} from "./displayPath.ts";

describe("displayPath helpers", () => {
  it("strips Windows verbatim disk prefixes for display only", () => {
    assert.equal(stripWindowsVerbatimPrefix("\\\\?\\C:\\foo\\bar"), "C:\\foo\\bar");
    assert.equal(stripWindowsVerbatimPrefix("\\\\?\\d:\\EOStage\\runtime"), "d:\\EOStage\\runtime");
    assert.equal(stripWindowsVerbatimPrefix("\\\\?\\E:/tools/gdal"), "E:/tools/gdal");
  });

  it("converts Windows verbatim UNC prefixes to standard UNC display paths", () => {
    assert.equal(
      stripWindowsVerbatimPrefix("\\\\?\\UNC\\server\\share\\eostage"),
      "\\\\server\\share\\eostage",
    );
    assert.equal(
      stripWindowsVerbatimPrefix("\\\\?\\unc\\nas01\\data\\file.tif"),
      "\\\\nas01\\data\\file.tif",
    );
  });

  it("leaves regular POSIX, Windows, relative, and whitespace-padded paths untouched", () => {
    assert.equal(stripWindowsVerbatimPrefix("C:\\Program Files\\EOStage"), "C:\\Program Files\\EOStage");
    assert.equal(stripWindowsVerbatimPrefix("/Applications/QGIS.app"), "/Applications/QGIS.app");
    assert.equal(stripWindowsVerbatimPrefix("runtime/gis"), "runtime/gis");
    assert.equal(stripWindowsVerbatimPrefix(" . "), " . ");
    assert.equal(stripWindowsVerbatimPrefix(""), "");
  });

  it("formats exact '.', '', and nullish install roots as the localized bundled label", () => {
    const label = "内置（随主程序）";
    assert.equal(formatRuntimeInstallPathForDisplay(".", label), label);
    assert.equal(formatRuntimeInstallPathForDisplay("", label), label);
    assert.equal(formatRuntimeInstallPathForDisplay(null, label), label);
    assert.equal(formatRuntimeInstallPathForDisplay(undefined, label), label);
  });

  it("preserves literal ' . ' and strips verbatim prefixes for real runtime roots", () => {
    const label = "Bundled (with app)";
    assert.equal(formatRuntimeInstallPathForDisplay(" . ", label), " . ");
    assert.equal(
      formatRuntimeInstallPathForDisplay("\\\\?\\C:\\Program Files\\EOStage\\runtime\\gis", label),
      "C:\\Program Files\\EOStage\\runtime\\gis",
    );
    assert.equal(
      formatRuntimeInstallPathForDisplay("\\\\?\\UNC\\fileserver\\apps\\eostage", label),
      "\\\\fileserver\\apps\\eostage",
    );
  });
});
