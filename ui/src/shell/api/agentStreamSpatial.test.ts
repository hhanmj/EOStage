import assert from "node:assert/strict";
import test from "node:test";
import { classifyStreamEvents } from "./agentStreamLogic.ts";

test("agentStreamLogic parses spatial workspace sync without inventing annotation fields", () => {
  const items = classifyStreamEvents([
    {
      seq: 1,
      kind: "workspace_sync",
      payload: {
        run_id: "run-spatial",
        action: "set_globe_view",
        projection: "globe",
        bbox: [102.0, 29.5, 102.3, 29.8],
        stage_annotations: [{ lng: 102.1, lat: 29.6, title: "震中" }],
      },
    },
    {
      seq: 2,
      kind: "workspace_sync",
      payload: {
        run_id: "run-spatial",
        action: "set_globe_view",
        stage_annotations: [],
      },
    },
    {
      seq: 3,
      kind: "workspace_sync",
      payload: {
        run_id: "run-spatial",
        action: "spatial_overlay",
        overlay_id: "sar-dist-1",
        recommended_orbit: "ascending",
        summary_zh: "升轨可用",
      },
    },
  ] as any);

  assert.equal(items.length, 3);
  const first = items[0] as any;
  assert.equal(first.action, "set_globe_view");
  assert.deepEqual(first.bbox, [102.0, 29.5, 102.3, 29.8]);
  assert.deepEqual(first.stage_annotations, [{ lng: 102.1, lat: 29.6, title: "震中" }]);
  assert.equal(Object.hasOwn(first.stage_annotations[0], "detail"), false);
  assert.equal(Object.hasOwn(first.stage_annotations[0], "category"), false);
  assert.deepEqual((items[1] as any).stage_annotations, []);
  assert.equal((items[2] as any).overlay_id, "sar-dist-1");
  assert.equal((items[2] as any).recommended_orbit, "ascending");
});
