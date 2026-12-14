import test from "node:test";
import assert from "node:assert/strict";
import {
  sarFilterProfile,
  buildSarFilters,
  resolveEffectiveNumericBounds,
  parseSarFilterNumberOrRange,
} from "./sarFilterProfile.ts";
import {
  validateConditions,
  conditionsToSearchParams,
} from "./manualConditionsLogic.ts";
import { buildUnifiedSearchRequest } from "./searchRequest.ts";

const TEST_AOI = {
  type: "Polygon",
  coordinates: [[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]],
};

test("SAR Path/Frame range input parsing, validation, and filter translation", async (t) => {
  await t.test("parseSarFilterNumberOrRange handles single integers, ranges, and invalid inputs", () => {
    assert.deepEqual(parseSarFilterNumberOrRange(""), { kind: "empty" });
    assert.deepEqual(parseSarFilterNumberOrRange(null), { kind: "empty" });
    assert.deepEqual(parseSarFilterNumberOrRange(85), { kind: "single", raw: "85", numeric: 85 });
    assert.deepEqual(parseSarFilterNumberOrRange(" 85 "), { kind: "single", raw: "85", numeric: 85 });
    assert.deepEqual(parseSarFilterNumberOrRange("1-85"), {
      kind: "range",
      startRaw: "1",
      endRaw: "85",
      startNum: 1,
      endNum: 85,
    });
    assert.deepEqual(parseSarFilterNumberOrRange(" 94 – 98 "), {
      kind: "range",
      startRaw: "94",
      endRaw: "98",
      startNum: 94,
      endNum: 98,
    });
    assert.deepEqual(parseSarFilterNumberOrRange("1~85"), {
      kind: "range",
      startRaw: "1",
      endRaw: "85",
      startNum: 1,
      endNum: 85,
    });
    assert.deepEqual(parseSarFilterNumberOrRange("1-85", { allowRange: false }), { kind: "invalid" });
    assert.deepEqual(parseSarFilterNumberOrRange("1-"), { kind: "invalid" });
    assert.deepEqual(parseSarFilterNumberOrRange("1-2-3"), { kind: "invalid" });
    assert.deepEqual(parseSarFilterNumberOrRange("1-85a"), { kind: "invalid" });
  });

  await t.test("validateConditions accepts valid legacy SAR ranges and rejects reversed/OOB/malformed ranges", () => {
    const s1 = sarFilterProfile("science.sentinel-1.standard.v1")!;
    const s1Orbit = resolveEffectiveNumericBounds(s1.relativeOrbit, []);
    const s1Frame = { ...s1.frame!, ...resolveEffectiveNumericBounds(s1.frame, []) };

    assert.equal(s1Orbit.supportsRange, true);
    assert.equal(s1Frame.supportsRange, true);

    for (const [ro, fr] of [
      ["1-85", "94-98"],
      [" 1 - 85 ", " 94 – 98 "],
      ["1~175", "0-7200"],
      ["85-85", "94-94"],
    ]) {
      assert.deepEqual(
        validateConditions({
          relativeOrbit: ro,
          frame: fr,
          relativeOrbitProfile: s1Orbit,
          frameProfile: s1Frame,
        }),
        [],
        `Range (${ro}, ${fr}) must pass validation for Sentinel-1`,
      );
    }

    const reversedErrors = validateConditions({
      relativeOrbit: "85-1",
      frame: "98-94",
      relativeOrbitProfile: s1Orbit,
      frameProfile: s1Frame,
    });
    assert.equal(reversedErrors.length, 2);
    assert.deepEqual(reversedErrors[0], { field: "relativeOrbit", message: "Path 起始值不能大于结束值" });
    assert.deepEqual(reversedErrors[1], { field: "frame", message: "Frame 起始值不能大于结束值" });

    const oobErrors = validateConditions({
      relativeOrbit: "0-85",
      frame: "94-7201",
      relativeOrbitProfile: s1Orbit,
      frameProfile: s1Frame,
    });
    assert.equal(oobErrors.length, 2);
    assert.equal(oobErrors[0].field, "relativeOrbit");
    assert.match(oobErrors[0].message, /1.*175/);
    assert.equal(oobErrors[1].field, "frame");
    assert.match(oobErrors[1].message, /0.*7200/);

    for (const bad of ["1-", "-85", "1-2-3", "1-85a", "1.5-2.5"]) {
      const errs = validateConditions({
        relativeOrbit: bad,
        relativeOrbitProfile: s1Orbit,
      });
      assert.equal(errs.length, 1, `Malformed range "${bad}" must be rejected`);
      assert.equal(errs[0].field, "relativeOrbit");
    }

    // SEASAT exactWidth=4 padded frame range
    const seasat = sarFilterProfile("science.seasat.sar.v1")!;
    const seasatFrame = { ...seasat.frame!, ...resolveEffectiveNumericBounds(seasat.frame, []) };
    assert.deepEqual(validateConditions({ frame: "0208-3458", frameProfile: seasatFrame }), []);
    assert.equal(validateConditions({ frame: "208-3458", frameProfile: seasatFrame }).length, 1);

    // Typed catalog sources (NISAR L / ALOS-2) reject range syntax
    const nisar = sarFilterProfile("science.nisar.l.rslc.provisional.v1")!;
    const nisarOrbit = resolveEffectiveNumericBounds(nisar.relativeOrbit, []);
    const nisarFrame = { ...nisar.frame!, ...resolveEffectiveNumericBounds(nisar.frame, []) };
    assert.equal(nisarOrbit.supportsRange, false);
    assert.equal(nisarFrame.supportsRange, false);
    const typedErrors = validateConditions({
      relativeOrbit: "1-85",
      frame: "94-98",
      relativeOrbitProfile: nisarOrbit,
      frameProfile: nisarFrame,
    });
    assert.equal(typedErrors.length, 2);
  });

  await t.test("conditionsToSearchParams and buildSarFilters translate legacy ranges into track_range and frame_range", () => {
    const s1 = sarFilterProfile("science.sentinel-1.standard.v1")!;
    const rangeParams = conditionsToSearchParams({
      resourceId: "science.sentinel-1.standard.v1",
      relativeOrbit: " 1 - 85 ",
      frame: "94–98",
      relativeOrbitProfile: resolveEffectiveNumericBounds(s1.relativeOrbit, []),
      frameProfile: { ...s1.frame!, ...resolveEffectiveNumericBounds(s1.frame, []) },
    });
    assert.equal(rangeParams.relativeOrbit, "1-85");
    assert.equal(rangeParams.frame, "94-98");

    const req = buildUnifiedSearchRequest({
      resourceId: "science.sentinel-1.standard.v1",
      aoiGeometry: TEST_AOI,
      aoiName: "Test AOI",
      relativeOrbit: rangeParams.relativeOrbit,
      frame: rangeParams.frame,
    });
    assert.deepEqual(req.filters.track_range, { start: "1", end: "85" });
    assert.deepEqual(req.filters.frame_range, { start: "94", end: "98" });
    assert.equal("relative_orbit" in req.filters, false);
    assert.equal("frame" in req.filters, false);

    // Reversed or malformed ranges must not silently truncate via parseInt
    const invalidFilters = buildSarFilters(s1, { relativeOrbit: "85-1", frame: "12a" });
    assert.equal("track_range" in invalidFilters, false);
    assert.equal("relative_orbit" in invalidFilters, false);
    assert.equal("frame_range" in invalidFilters, false);
    assert.equal("frame" in invalidFilters, false);

    // SEASAT (legacy with path + 4-digit padded asf_frame)
    const seasat = sarFilterProfile("science.seasat.sar.v1")!;
    const seasatFilters = buildSarFilters(seasat, { path: "1-243", frame: "0208-3458" });
    assert.deepEqual(seasatFilters.track_range, { start: "1", end: "243" });
    assert.deepEqual(seasatFilters.frame_range, { start: "0208", end: "3458" });
    assert.equal("path" in seasatFilters, false);
    assert.equal("asf_frame" in seasatFilters, false);

    // Typed sources (ALOS-2 / NISAR) must never emit track_range / frame_range
    const alos2 = sarFilterProfile("science.alos-2.palsar-2.scansar-l1.1.v1")!;
    const alos2Filters = buildSarFilters(alos2, { path: "1-85", frame: "94-98" });
    assert.equal("track_range" in alos2Filters, false);
    assert.equal("frame_range" in alos2Filters, false);
    assert.equal("path" in alos2Filters, false);
    assert.equal("frame" in alos2Filters, false);
  });
});
