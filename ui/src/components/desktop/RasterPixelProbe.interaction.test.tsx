import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "@/lib/desktopShellBridge";
import { CompletedTaskRasterProbe } from "./CompletedTaskRasterProbe";
import { RasterPixelProbePanel, rasterPixelProbeErrorText } from "./RasterPixelProbePanel";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
});

function installBridge(application: Record<string, unknown>) {
  registerTestDesktopShellBridge({ kind: "tauri", application } as unknown as DesktopShellBridge);
}

const available = {
  ok: true,
  available: true,
  source_path: "fixture-output/dem.tif",
  reason_code: null,
  reason: null,
};

const probeResult = {
  ok: true,
  source: "fixture-output/dem.tif",
  lon: 117.125,
  lat: 31.75,
  projected_coord: [117.125, 31.75],
  crs: "GEOGCS[\"WGS 84\"]",
  width: 10,
  height: 10,
  in_bounds: true,
  col: 1,
  row: 1,
  bands: [],
};

test("completed archive-only output does not offer the raster probe", async () => {
  let calls = 0;
  installBridge({ gisRasterProbeSource: async () => { calls += 1; return { ...available, available: false, source_path: null, reason_code: "DEM_INVALID_RASTER" }; } });
  const view = render(<CompletedTaskRasterProbe sourcePath="fixture-output" />);
  await waitFor(() => assert.equal(calls, 1));
  assert.equal(view.queryByTestId("raster-pixel-probe-panel") === null, true);
});

test("a readable raster uses the task bbox center as probe defaults", async () => {
  installBridge({ gisRasterProbeSource: async () => available, gisRasterPixelProbe: async () => probeResult });
  const view = render(<CompletedTaskRasterProbe sourcePath="fixture-output" defaultLon={117.125} defaultLat={31.75} />);
  await waitFor(() => {
    assert.equal((view.getByTestId("pixel-probe-lon-input") as HTMLInputElement).value, "117.12500");
    assert.equal((view.getByTestId("pixel-probe-lat-input") as HTMLInputElement).value, "31.75000");
  });
  fireEvent.click(view.getByTestId("pixel-probe-run-btn"));
  await waitFor(() => assert.ok(view.getByTestId("pixel-probe-results")));
});

test("missing bbox leaves coordinates empty instead of guessing Hefei", () => {
  const view = render(<RasterPixelProbePanel sourcePath="fixture-output/dem.tif" />);
  assert.equal((view.getByTestId("pixel-probe-lon-input") as HTMLInputElement).value, "");
  assert.equal((view.getByTestId("pixel-probe-lat-input") as HTMLInputElement).value, "");
});

test("typed GIS failures retain native code and real reason", async () => {
  installBridge({
    gisRasterPixelProbe: async () => {
      throw { code: "V3_GIS_RASTER_PIXEL_PROBE_FAILED", context: "GIS_ENGINE_UNAVAILABLE: 本地地理读写组件未安装" };
    },
  });
  const view = render(<RasterPixelProbePanel sourcePath="fixture-output/dem.tif" defaultLon={117} defaultLat={31} />);
  fireEvent.click(view.getByTestId("pixel-probe-run-btn"));
  await waitFor(() => assert.match(view.getByRole("alert").textContent || "", /GIS_ENGINE_UNAVAILABLE: 本地地理读写组件未安装/));
  assert.match(rasterPixelProbeErrorText({ code: "V3_GIS_RASTER_PIXEL_PROBE_FAILED", context: "DEM_INVALID_RASTER: 目标栅格不可读取" }), /DEM_INVALID_RASTER: 目标栅格不可读取/);
  assert.equal(
    rasterPixelProbeErrorText({ code: "V3_GIS_RASTER_PIXEL_PROBE_FAILED", context: "DEM_INVALID_RASTER: DEM_INVALID_RASTER: 本地栅格文件不可读" }),
    "DEM_INVALID_RASTER: 本地栅格文件不可读",
  );
});

test("unsupported host and out-of-bounds results stay explicit", async () => {
  const unsupported = render(<RasterPixelProbePanel sourcePath="fixture-output/dem.tif" defaultLon={117} defaultLat={31} />);
  fireEvent.click(unsupported.getByTestId("pixel-probe-run-btn"));
  await waitFor(() => assert.match(unsupported.getByRole("alert").textContent || "", /当前运行环境暂不支持/));
  unsupported.unmount();

  installBridge({ gisRasterPixelProbe: async () => ({ ...probeResult, in_bounds: false }) });
  const outside = render(<RasterPixelProbePanel sourcePath="fixture-output/dem.tif" defaultLon={117} defaultLat={31} />);
  fireEvent.click(outside.getByTestId("pixel-probe-run-btn"));
  await waitFor(() => assert.match(outside.getByTestId("pixel-probe-results").textContent || "", /超出当前栅格覆盖范围/));
});
