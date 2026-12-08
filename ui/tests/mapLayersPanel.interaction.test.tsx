import "../src/test-utils/setup-dom";
import assert from "node:assert/strict";
import test, { beforeEach } from "node:test";
import React from "react";
import { registerHooks } from "node:module";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { cleanup, fireEvent, render } from "../src/test-utils/render-harness";
import { LOCALE_STORAGE_KEY } from "../src/i18n";
import {
  getMapLayerStoreSnapshot,
  registerExternalMapLayer,
  resetMapLayerStoreForTest,
} from "../src/lib/mapLayerStore";

import { transformSync } from "esbuild";

const scopedSource = (url: string) =>
  `import.meta.env ??= { DEV: true };\n${readFileSync(fileURLToPath(url), "utf8")}`;
const hooks = registerHooks({
  load(url, context, nextLoad) {
    if (url.endsWith("/WorkbenchMap.tsx") || url.endsWith("/WorkbenchMap")) {
      return {
        format: "module",
        shortCircuit: true,
        source: transformSync(scopedSource(url), { loader: "tsx", format: "esm", jsx: "automatic" }).code,
      };
    }
    return nextLoad(url, context);
  },
});

const { WorkbenchMap } = await import("../src/components/WorkbenchMap.tsx");
hooks.deregister();

const AOI = { west: 110, south: 30, east: 111, north: 31, crs: "EPSG:4326" as const };

const SCENES = [
  {
    scene_id: "S1A-LAYER-01",
    product_key: "S1A-LAYER-01",
    platform: "Sentinel-1A",
    product_type: "SLC",
    beam_mode: "IW",
    polarization: "VV+VH",
    acquisition_datetime: "2026-10-01T10:00:00Z",
    orbit_direction: "ascending",
    footprint_bbox: { west: 110.1, south: 30.1, east: 110.9, north: 30.9, crs: "EPSG:4326" },
  },
] as any[];

beforeEach(() => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "zh-CN");
  resetMapLayerStoreForTest();
});

test.afterEach(() => {
  cleanup();
});

function mountMap() {
  return render(
    <div style={{ width: 900, height: 640 }}>
      <WorkbenchMap
        declutter
        chrome="panel"
        bbox={AOI}
        aoiBbox={AOI}
        aoiName="测试 AOI"
        scenes={SCENES}
        layerKey="osm"
        tiandituToken=""
        drawMode="rect"
        drawActive={false}
        onLayerChange={() => {}}
        onDrawModeChange={() => {}}
        onDrawActiveChange={() => {}}
        onClearLayers={() => {}}
        onRectDraw={() => {}}
        onPolygonDraw={() => {}}
        onPointDraw={() => {}}
      />
    </div>,
  );
}

test("Layers button opens the production Variant A manager backed by the unified store", () => {
  const view = mountMap();
  // Panel is closed until the toolbar Layers button is pressed
  assert.equal(view.queryByTestId("gis-layer-manager"), null);

  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  const panel = view.getByTestId("gis-layer-manager");
  assert.ok(panel);
  assert.ok(view.getByTestId("gis-layer-row-aoi:active"));
  assert.ok(view.getByTestId("gis-layer-row-workbench:scene-footprints"));
  // Footer strip keeps basemap chips and the tile download workbench entry
  assert.ok(view.getByTestId("map-open-tile-download-workbench-btn"));
  assert.ok(view.container.textContent?.includes("底图"));

  // Toggle footprints visibility through the production panel -> store record hides
  const footprintsRow = view.getByTestId("gis-layer-row-workbench:scene-footprints");
  const toggle = Array.from(footprintsRow.querySelectorAll("button"))
    .find((button) => (button.getAttribute("aria-label") ?? "").includes("工作台检索足迹"));
  assert.ok(toggle, "footprint visibility toggle must render");
  fireEvent.click(toggle!);
  const record = getMapLayerStoreSnapshot().workspaces.manual.layersById["workbench:scene-footprints"];
  assert.equal(record?.visible, false);
  assert.equal(footprintsRow.getAttribute("data-visible"), "false");
});

test("declarative external overlays plug into the production panel without map edits", () => {
  registerExternalMapLayer("manual", {
    id: "insar:los-velocity",
    providerId: "insar-velocity-plugin",
    kind: "external_raster",
    title: "InSAR LOS Velocity",
    persistence: "persistent",
    opacity: 0.75,
    legend: {
      continuous: { min: -40, max: 40, unit: "mm/yr", palette: ["#b91c1c", "#f8fafc", "#1d4ed8"] },
    },
    source: { bbox: AOI, tileUrlTemplate: "https://example.invalid/insar/{z}/{x}/{y}.png", maxZoom: 16 },
  });
  const view = mountMap();
  fireEvent.click(view.getByTestId("map-tool-btn-layers"));
  const row = view.getByTestId("gis-layer-row-insar:los-velocity");
  assert.equal(row.getAttribute("data-origin"), "external");
  assert.ok(row.textContent?.includes("InSAR LOS Velocity"));
  assert.ok(row.textContent?.includes("扩展"));
});
