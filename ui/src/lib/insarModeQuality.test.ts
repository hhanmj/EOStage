import test from "node:test";
import assert from "node:assert/strict";

import type { InsarModeQualityVerdict } from "@/shell/api/insarMintpy";
import { selectCanonicalInsarModeQuality } from "./insarModeQuality.ts";

function verdict(status: string, verdictId: string): InsarModeQualityVerdict {
  return {
    contract_version: 2,
    schema_version: 2,
    base_mode: "no",
    corrected_mode: "height_correlation",
    mode: "height_correlation",
    comparison_scope: "no_vs_corrected_mintpy_products",
    status,
    verdict_id: verdictId,
    provenance: {
      base_mode: "no",
      corrected_mode: "height_correlation",
      base_observed_modes: ["no"],
      corrected_observed_modes: ["height_correlation"],
      corrected_inputs_distinct: true,
      base_timeseries_mode: "no",
      base_velocity_mode: "no",
      corrected_timeseries_mode: "height_correlation",
      corrected_velocity_mode: "height_correlation",
    },
    reasons: [],
    metrics: {},
    thresholds: {},
    inputs: {},
  };
}

test("Step 05 and the Agent snapshot select the same canonical verdict precedence", () => {
  const overview = verdict("RISK", "a".repeat(64));
  const corrections = verdict("FAIL", "b".repeat(64));
  const pipeline = verdict("PASS", "c".repeat(64));
  assert.equal(selectCanonicalInsarModeQuality(overview, corrections, pipeline), overview);
  assert.equal(selectCanonicalInsarModeQuality(null, corrections, pipeline), corrections);
  assert.equal(selectCanonicalInsarModeQuality(null, undefined, pipeline), pipeline);
  assert.equal(selectCanonicalInsarModeQuality(null, undefined, null), null);
});
