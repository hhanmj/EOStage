import assert from "node:assert/strict";
import test from "node:test";
import { metersPerPixel, resolveMetricScale } from "./mapScale.ts";

test("metric scale uses latitude and zoom and chooses a crisp rounded distance", () => {
  assert.ok(metersPerPixel(60, 5) < metersPerPixel(0, 5));
  assert.ok(metersPerPixel(0, 6) < metersPerPixel(0, 5));
  assert.deepEqual(resolveMetricScale(1000, 88), { widthPx: 50, label: "50 km" });
  assert.deepEqual(resolveMetricScale(1, 88), { widthPx: 50, label: "50 m" });
});
