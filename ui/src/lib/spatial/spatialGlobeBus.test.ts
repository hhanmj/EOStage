import assert from "node:assert/strict";
import test from "node:test";
import {
  cacheSpatialOverlay,
  getCachedSpatialOverlay,
  getLatestSpatialOverlay,
  getLatestStageAnnotations,
  publishSpatialGlobeCommand,
  resetSpatialGlobeBusForTest,
  subscribeSpatialGlobeCommands,
  type SpatialGlobeCommand,
} from "./spatialGlobeBus.ts";
import type { SarDistortionAnalysisResult } from "../desktopShellBridge.ts";

test.afterEach(() => {
  resetSpatialGlobeBusForTest();
});

test("spatialGlobeBus queues pending commands until subscriber mounts and caches overlays & annotations", () => {
  const sampleOverlay: SarDistortionAnalysisResult = {
    ok: true,
    overlay_id: "sar-dist-unit-1",
    bbox: [102.0, 29.5, 102.2, 29.7],
    dem_source: "AWS Terrarium DEM",
    dem_zoom: 11,
    grid_width: 128,
    grid_height: 128,
    pixel_size_m: 120.5,
    recommended_orbit: "descending",
    summary_zh: "建议降轨成像",
  };

  publishSpatialGlobeCommand({
    type: "set_view",
    projection: "globe",
    terrain3d: true,
    pitchDeg: 52,
    zoom: 11.2,
    orbitTour: true,
    annotations: [
      {
        lng: 102.23,
        lat: 29.59,
        title: "泸定震中",
        category: "epicenter",
      },
    ],
  });
  publishSpatialGlobeCommand({
    type: "attach_overlay",
    overlayId: sampleOverlay.overlay_id,
    result: sampleOverlay,
  });

  assert.equal(getCachedSpatialOverlay("sar-dist-unit-1")?.recommended_orbit, "descending");
  assert.equal(getLatestSpatialOverlay()?.overlay_id, "sar-dist-unit-1");
  assert.equal(getLatestStageAnnotations().length, 1);
  assert.equal(getLatestStageAnnotations()[0].title, "泸定震中");

  const received: SpatialGlobeCommand[] = [];
  const unsubscribe = subscribeSpatialGlobeCommands((cmd) => {
    received.push(cmd);
  });

  assert.equal(received.length, 2);
  assert.equal(received[0].type, "set_view");
  if (received[0].type === "set_view") {
    assert.equal(received[0].zoom, 11.2);
    assert.equal(received[0].orbitTour, true);
  }
  assert.equal(received[1].type, "attach_overlay");

  publishSpatialGlobeCommand({ type: "set_view", projection: "mercator" });
  assert.equal(received.length, 3);
  assert.equal(received[2].type, "set_view");

  unsubscribe();
  cacheSpatialOverlay({ ...sampleOverlay, overlay_id: "sar-dist-unit-2" });
  assert.equal(getLatestSpatialOverlay()?.overlay_id, "sar-dist-unit-2");
});
