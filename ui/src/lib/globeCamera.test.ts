import assert from "node:assert/strict";
import test from "node:test";
import {
  computeGlobeButtonTargetZoom,
  configureGlobeZoomHandlers,
  easeOutCubic,
  GLOBE_MAP_BEARING_SNAP_DEG,
  GLOBE_ZOOM_CONFIG,
} from "./spatial/globeCamera.ts";

test("3D globe disables MapLibre north bearing auto-snap", () => {
  assert.equal(GLOBE_MAP_BEARING_SNAP_DEG, 0);
});

test("3D zoom configuration is decoupled from and slower than 2D/MapLibre defaults", () => {
  // MapLibre defaults: wheelZoomRate=1/450, trackpadZoomRate=1/100, touchZoomRate=1, buttonStep=1
  assert.ok(GLOBE_ZOOM_CONFIG.wheelZoomRate > 0 && GLOBE_ZOOM_CONFIG.wheelZoomRate < 1 / 450);
  assert.ok(GLOBE_ZOOM_CONFIG.trackpadZoomRate > 0 && GLOBE_ZOOM_CONFIG.trackpadZoomRate < 1 / 100);
  assert.ok(GLOBE_ZOOM_CONFIG.touchZoomRate > 0 && GLOBE_ZOOM_CONFIG.touchZoomRate < 1);
  assert.ok(GLOBE_ZOOM_CONFIG.buttonStep > 0 && GLOBE_ZOOM_CONFIG.buttonStep < 1);
  assert.ok(GLOBE_ZOOM_CONFIG.buttonDurationMs > 500);
});

test("configureGlobeZoomHandlers applies wheel, trackpad, and touch zoom rates", () => {
  const calls: Array<{ method: string; value: number | undefined }> = [];
  configureGlobeZoomHandlers({
    scrollZoom: {
      setWheelZoomRate(rate) { calls.push({ method: "wheel", value: rate }); },
      setZoomRate(rate) { calls.push({ method: "trackpad", value: rate }); },
    },
    touchZoomRotate: {
      setZoomRate(rate) { calls.push({ method: "touch", value: rate }); },
    },
  });
  assert.deepEqual(calls, [
    { method: "wheel", value: GLOBE_ZOOM_CONFIG.wheelZoomRate },
    { method: "trackpad", value: GLOBE_ZOOM_CONFIG.trackpadZoomRate },
    { method: "touch", value: GLOBE_ZOOM_CONFIG.touchZoomRate },
  ]);
});

test("computeGlobeButtonTargetZoom steps smoothly, accumulates rapid clicks, and clamps bounds", () => {
  const step1 = computeGlobeButtonTargetZoom({
    currentZoom: 4,
    direction: 1,
    pendingTarget: null,
    nowMs: 1000,
  });
  assert.equal(step1, 4 + GLOBE_ZOOM_CONFIG.buttonStep);

  // Rapid second click while first easing is active accumulates from pending target
  const step2 = computeGlobeButtonTargetZoom({
    currentZoom: 4.1,
    direction: 1,
    pendingTarget: { zoom: step1, expiresAt: 1660 },
    nowMs: 1150,
  });
  assert.equal(step2, 4 + GLOBE_ZOOM_CONFIG.buttonStep * 2);

  // Expired pending target falls back to live currentZoom
  const afterExpiry = computeGlobeButtonTargetZoom({
    currentZoom: 6,
    direction: -1,
    pendingTarget: { zoom: step2, expiresAt: 1660 },
    nowMs: 1700,
  });
  assert.equal(afterExpiry, 6 - GLOBE_ZOOM_CONFIG.buttonStep);

  // Clamps to [minZoom, maxZoom]
  assert.equal(
    computeGlobeButtonTargetZoom({ currentZoom: 17.8, direction: 1, nowMs: 1000 }),
    GLOBE_ZOOM_CONFIG.maxZoom,
  );
  assert.equal(
    computeGlobeButtonTargetZoom({ currentZoom: 0.2, direction: -1, nowMs: 1000 }),
    GLOBE_ZOOM_CONFIG.minZoom,
  );
});

test("easeOutCubic is monotonic in [0, 1] and hits exact endpoints", () => {
  assert.equal(easeOutCubic(-0.5), 0);
  assert.equal(easeOutCubic(0), 0);
  assert.ok(easeOutCubic(0.25) > 0.25);
  assert.ok(easeOutCubic(0.5) > easeOutCubic(0.25));
  assert.ok(easeOutCubic(0.75) > easeOutCubic(0.5));
  assert.equal(easeOutCubic(1), 1);
  assert.equal(easeOutCubic(1.5), 1);
});
