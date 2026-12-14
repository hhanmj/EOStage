import test from "node:test";
import assert from "node:assert/strict";
import {
  buildManualConditionTags,
  manualConditionsChanged,
} from "../src/components/desktop/manualSearchConditions.ts";
import { buildUnifiedSearchRequest } from "../src/shell/api/searchRequest.ts";

const TEST_AOI = {
  type: "Polygon",
  coordinates: [[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]],
};

test("buildManualConditionTags and manualConditionsChanged support track_range and frame_range", () => {
  const req = buildUnifiedSearchRequest({
    resourceId: "science.sentinel-1.standard.v1",
    aoiGeometry: TEST_AOI,
    aoiName: "Test AOI",
    relativeOrbit: "1-85",
    frame: "94-98",
  });

  const tags = buildManualConditionTags(req);
  assert.ok(tags.some((tag) => tag.id === "relativeOrbit" && tag.label === "Path" && tag.text === "1–85"));
  assert.ok(tags.some((tag) => tag.id === "frame" && tag.label === "Frame" && tag.text === "94–98"));

  assert.equal(
    manualConditionsChanged(req, {
      resourceId: "science.sentinel-1.standard.v1",
      aoiGeometry: TEST_AOI,
      aoiName: "Test AOI",
      startDate: null,
      endDate: null,
      productType: "",
      orbitDirection: "all",
      relativeOrbit: "1-85",
      frame: "94-98",
    }),
    false,
  );

  // Legacy source using path (ALOS PALSAR) maps track_range tag id to "path"
  const palsarReq = buildUnifiedSearchRequest({
    resourceId: "science.alos.palsar.v1",
    aoiGeometry: TEST_AOI,
    aoiName: "Test AOI",
    path: "10-20",
    frame: "600-650",
  });
  const palsarTags = buildManualConditionTags(palsarReq);
  assert.ok(palsarTags.some((tag) => tag.id === "path" && tag.label === "Path" && tag.text === "10–20"));
  assert.ok(palsarTags.some((tag) => tag.id === "frame" && tag.label === "Frame" && tag.text === "600–650"));
});
