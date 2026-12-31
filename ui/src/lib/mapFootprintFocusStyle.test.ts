import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  UNIFIED_ANCHOR_AOI_TOP,
  UNIFIED_ANCHOR_CATALOG_FOOTPRINTS,
  UNIFIED_ANCHOR_RASTER_TOP,
} from "./mapLayers/unifiedTypes.ts";
import { ANCHOR_RANK_MAP } from "./mapLayers/unifiedZOrder.ts";

const css = readFileSync(new URL("../index.css", import.meta.url), "utf8");
const workbenchMap = readFileSync(
  new URL("../components/WorkbenchMap.tsx", import.meta.url),
  "utf8",
);
const allowedSceneFocusSelector = ".scene-footprint:focus";

function selectorsWithOutlineNone(source: string): string[] {
  const selectors: string[] = [];
  const rules = /([^{}]+)\{([^{}]*)\}/g;
  for (const match of source.matchAll(rules)) {
    if (!/\boutline\s*:\s*none\b/.test(match[2])) continue;
    selectors.push(...match[1].split(",").map((selector) => selector.trim()).filter(Boolean));
  }
  return selectors;
}

function assertSceneFocusOutlineContract(source: string): void {
  for (const selector of selectorsWithOutlineNone(source)) {
    if (!selector.includes(":focus")) continue;
    assert.equal(selector, allowedSceneFocusSelector);
  }
}

test("selected scene SVG focus removes only its bounding-box outline", () => {
  assert.match(
    css,
    /\.scene-footprint:focus\s*\{[^}]*outline:\s*none/s,
  );
  assert.doesNotMatch(css, /(?:^|\})\s*\*:focus[^\{]*\{[^}]*outline:\s*none/s);
  assert.doesNotMatch(css, /\.leaflet-interactive:focus\s*\{[^}]*outline:\s*none/s);
  assertSceneFocusOutlineContract(css);
});

test("WorkbenchMap has no Leaflet imports and index.css keeps focus-visible contract clean", () => {
  assert.doesNotMatch(workbenchMap, /from\s+["'](?:react-)?leaflet["']/);
  assert.doesNotMatch(css, /\.scene-footprint(?:\.leaflet-interactive)?:focus-visible/);
});

test("scene focus contract rejects broad focus-outline fixtures", () => {
  const fixtures = [
    "svg path:focus { outline: none; }",
    ".leaflet-container .leaflet-interactive:focus { outline: none; }",
    "*:focus { outline: none; }",
    `${allowedSceneFocusSelector}, svg path:focus { outline: none; }`,
  ];

  for (const fixture of fixtures) {
    assert.throws(() => assertSceneFocusOutlineContract(fixture), assert.AssertionError);
  }
});

test("MapLibre 9-anchor stack places hollow AOI strictly below search footprints and reserves AOI_TOP for edit handles", () => {
  const globeMap = readFileSync(
    new URL("../components/WorkbenchGlobeMap.tsx", import.meta.url),
    "utf8",
  );
  const renderer = readFileSync(
    new URL("./spatial/unifiedMapLibreRenderer.ts", import.meta.url),
    "utf8",
  );
  assert.ok(
    ANCHOR_RANK_MAP[UNIFIED_ANCHOR_RASTER_TOP] <
      ANCHOR_RANK_MAP[UNIFIED_ANCHOR_CATALOG_FOOTPRINTS],
    "search footprints sit above analytical rasters",
  );
  assert.ok(
    ANCHOR_RANK_MAP[UNIFIED_ANCHOR_CATALOG_FOOTPRINTS] <
      ANCHOR_RANK_MAP[UNIFIED_ANCHOR_AOI_TOP],
    "AOI edit handle anchor sits above footprints",
  );
  assert.match(
    renderer,
    /passiveAoiEntries\.push\(entry\)/,
    "hollow passive AOI layers must be routed below search footprints in syncStackOrder",
  );
  assert.match(
    renderer,
    /const passiveAoiBeforeId = firstFootprintLayerId \?\? catalogBeforeId;/,
    "ensureUnifiedAoiOnTop must keep hollow AOI strictly below scene footprints",
  );
  // WorkbenchMap delegates both 2D and 3D rendering to WorkbenchGlobeMap.
  assert.match(workbenchMap, /<WorkbenchGlobeMap\b/);
  // In WorkbenchGlobeMap, scene footprints and selected halos are synced with dedicated MapLibre layers.
  assert.match(globeMap, /const layerId = "globe-scene-fill";/);
  assert.match(globeMap, /const layerId = "globe-selected-fill";/);
  assert.match(globeMap, /"globe-aoi-fill"/);
});
