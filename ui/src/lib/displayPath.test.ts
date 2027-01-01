import assert from "node:assert/strict";
import test from "node:test";
import {
  detectIsWindowsPlatform,
  formatInstallPathForDisplay,
  stripWindowsVerbatimPrefix,
} from "./displayPath.ts";

test("stripWindowsVerbatimPrefix strips Windows verbatim drive and UNC prefixes", () => {
  assert.equal(
    stripWindowsVerbatimPrefix("\\\\?\\C:\\Program Files\\EOStage\\runtime\\gis"),
    "C:\\Program Files\\EOStage\\runtime\\gis",
  );
  assert.equal(
    stripWindowsVerbatimPrefix("\\\\?\\d:/EOStage/cache"),
    "d:/EOStage/cache",
  );
  assert.equal(
    stripWindowsVerbatimPrefix("\\\\?\\UNC\\server\\share\\EOStage"),
    "\\\\server\\share\\EOStage",
  );
  assert.equal(
    stripWindowsVerbatimPrefix("\\\\?\\unc\\nas01\\data\\dem"),
    "\\\\nas01\\data\\dem",
  );
});

test("stripWindowsVerbatimPrefix leaves normal POSIX, Windows, and UNC paths unchanged", () => {
  assert.equal(stripWindowsVerbatimPrefix("/Applications/EOStage.app"), "/Applications/EOStage.app");
  assert.equal(stripWindowsVerbatimPrefix("C:\\EOStage\\runtime"), "C:\\EOStage\\runtime");
  assert.equal(stripWindowsVerbatimPrefix("\\\\server\\share\\folder"), "\\\\server\\share\\folder");
  assert.equal(stripWindowsVerbatimPrefix("runtime/gis"), "runtime/gis");
  assert.equal(stripWindowsVerbatimPrefix(""), "");
  assert.equal(stripWindowsVerbatimPrefix("\\\\?\\Volume{abc-123}\\foo"), "\\\\?\\Volume{abc-123}\\foo");
});

test("formatInstallPathForDisplay maps empty and dot paths to bundled label", () => {
  const bundledZh = "内置（随主程序）";
  const bundledEn = "Bundled (with app)";
  assert.equal(formatInstallPathForDisplay(".", bundledZh), bundledZh);
  assert.equal(formatInstallPathForDisplay("  .  ", bundledEn), bundledEn);
  assert.equal(formatInstallPathForDisplay("", bundledZh), bundledZh);
  assert.equal(formatInstallPathForDisplay("   ", bundledEn), bundledEn);
  assert.equal(formatInstallPathForDisplay(null, bundledEn), bundledEn);
  assert.equal(
    formatInstallPathForDisplay("\\\\?\\C:\\EOStage\\runtime\\gis", bundledEn),
    "C:\\EOStage\\runtime\\gis",
  );
  assert.equal(
    formatInstallPathForDisplay("runtime/vertical-grids", bundledEn),
    "runtime/vertical-grids",
  );
});

test("detectIsWindowsPlatform detects Windows without matching Darwin", () => {
  assert.equal(detectIsWindowsPlatform({ userAgentDataPlatform: "Windows" }), true);
  assert.equal(detectIsWindowsPlatform({ userAgentDataPlatform: "macOS" }), false);
  assert.equal(detectIsWindowsPlatform({ userAgentDataPlatform: "Linux" }), false);
  assert.equal(detectIsWindowsPlatform({ platform: "Win32" }), true);
  assert.equal(detectIsWindowsPlatform({ platform: "Win64" }), true);
  assert.equal(detectIsWindowsPlatform({ platform: "MacIntel" }), false);
  assert.equal(detectIsWindowsPlatform({ platform: "Darwin" }), false);
  assert.equal(
    detectIsWindowsPlatform({ userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)" }),
    true,
  );
  assert.equal(
    detectIsWindowsPlatform({ userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)" }),
    false,
  );
  assert.equal(detectIsWindowsPlatform({}), false);
});
