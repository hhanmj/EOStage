import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  parseInsarParamSuggestions,
  buildInsarParamDiffs,
  type InsarCurrentParamsSnapshot,
} from "./insarParamSuggestions.ts";

describe("insarParamSuggestions", () => {
  it("parses fenced insar-params block with Step 01 and Step 04 fields", () => {
    const md = [
      "建议收紧基线阈值并启用桥接解缠改正：",
      "```insar-params",
      JSON.stringify({
        rationale: "山区植被区相干性偏低，建议缩短时间基线并启用 bridging 改正。",
        params: {
          maxTemporalBaselineDays: 48,
          maxPerpendicularBaselineMeters: 150,
          coherenceThreshold: 0.65,
          tropoMethod: "pyaps",
          unwrapErrorMethod: "bridging",
          referenceLalo: "19.4326, -99.1332",
        },
      }),
      "```",
    ].join("\n");

    const blocks = parseInsarParamSuggestions(md);
    assert.equal(blocks.length, 1);
    assert.deepEqual(blocks[0].targetSteps, ["step01", "step04"]);
    assert.equal(blocks[0].patch.maxTemporalBaselineDays, 48);
    assert.equal(blocks[0].patch.maxPerpendicularBaselineMeters, 150);
    assert.equal(blocks[0].patch.coherenceThreshold, 0.65);
    assert.equal(blocks[0].patch.tropoMethod, "pyaps");
    assert.equal(blocks[0].patch.unwrapErrorMethod, "bridging");
    assert.equal(blocks[0].patch.referenceLalo, "19.4326, -99.1332");
    assert.ok(blocks[0].rationale?.includes("相干性偏低"));
  });

  it("parses json block with per-field rationale objects and snake_case aliases", () => {
    const md = [
      "```json",
      JSON.stringify({
        coherence_threshold: { value: 0.72, rationale: "过滤低相干农田像元" },
        tropo_method: { value: "height_correlation", rationale: "高差显著且无 ERA5 凭据" },
      }),
      "```",
    ].join("\n");

    const blocks = parseInsarParamSuggestions(md);
    assert.equal(blocks.length, 1);
    assert.deepEqual(blocks[0].targetSteps, ["step04"]);
    assert.equal(blocks[0].items.length, 2);
    assert.equal(blocks[0].items[0].rationale, "过滤低相干农田像元");
    assert.equal(blocks[0].patch.tropoMethod, "height_correlation");
  });

  it("rejects out-of-range values, invalid enums, invalid coordinates, and non-InSAR JSON", () => {
    const md = [
      "```json",
      JSON.stringify({ unrelated: true, count: 42 }),
      "```",
      "```insar-params",
      JSON.stringify({
        coherenceThreshold: 1.5,
        tropoMethod: "invalid_mode",
        unwrapErrorMethod: "magic",
        referenceLalo: "95.0, 200.0",
        maxTemporalBaselineDays: -10,
        maxPerpendicularBaselineMeters: 180,
      }),
      "```",
    ].join("\n");

    const blocks = parseInsarParamSuggestions(md);
    assert.equal(blocks.length, 1);
    assert.deepEqual(blocks[0].patch, { maxPerpendicularBaselineMeters: 180 });
  });

  it("builds accurate current -> suggested diff rows", () => {
    const md = [
      "```insar-params",
      JSON.stringify({
        tropoMethod: "opera",
        coherenceThreshold: 0.7,
        referenceLalo: "auto",
      }),
      "```",
    ].join("\n");

    const blocks = parseInsarParamSuggestions(md);
    const current: InsarCurrentParamsSnapshot = {
      maxTemporalBaselineDays: "0",
      maxPerpendicularBaselineMeters: "0",
      coherenceThreshold: "0.7",
      tropoMethod: "pyaps",
      unwrapErrorMethod: "bridging",
      referenceLalo: "19.43, -99.13",
    };

    const diffs = buildInsarParamDiffs(blocks[0], current);
    assert.equal(diffs.length, 3);
    assert.equal(diffs[0].changed, true);
    assert.equal(diffs[0].currentValue, "pyaps");
    assert.equal(diffs[0].suggestedValue, "opera");
    assert.equal(diffs[1].changed, false);
    assert.equal(diffs[2].changed, true);
  });

  it("rejects empty/whitespace strings, coherenceThreshold <= 0, and non-decimal referenceLalo literals", () => {
    const md = [
      "```insar-params",
      JSON.stringify({
        maxTemporalBaselineDays: "",
        maxPerpendicularBaselineMeters: "   ",
        coherenceThreshold: 0,
        referenceLalo: "0x13, -99.1",
      }),
      "```",
      "```insar-params",
      JSON.stringify({
        referenceLalo: "0b10, 10",
        coherenceThreshold: "0.0",
      }),
      "```",
      "```insar-params",
      JSON.stringify({
        referenceLalo: "0o7, 10",
      }),
      "```",
      "```insar-params",
      JSON.stringify({
        referenceLalo: "19.43260 -99.13320",
        coherenceThreshold: "0.45",
      }),
      "```",
    ].join("\n");

    const blocks = parseInsarParamSuggestions(md);
    assert.equal(blocks.length, 1);
    assert.deepEqual(blocks[0].patch, {
      referenceLalo: "19.4326, -99.1332",
      coherenceThreshold: 0.45,
    });
  });

  it("defaults empty coherenceThreshold display value to Step 04 default 0.4", () => {
    const md = [
      "```insar-params",
      JSON.stringify({ coherenceThreshold: 0.65 }),
      "```",
    ].join("\n");
    const blocks = parseInsarParamSuggestions(md);
    const current: InsarCurrentParamsSnapshot = {
      maxTemporalBaselineDays: "",
      maxPerpendicularBaselineMeters: "",
      coherenceThreshold: "",
      tropoMethod: "pyaps",
      unwrapErrorMethod: "no",
      referenceLalo: "",
    };
    const diffs = buildInsarParamDiffs(blocks[0], current);
    assert.equal(diffs.length, 1);
    assert.equal(diffs[0].currentValue, "0.4");
    assert.equal(diffs[0].suggestedValue, "0.65");
    assert.equal(diffs[0].changed, true);
  });
});
