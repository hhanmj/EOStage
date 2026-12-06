import assert from "node:assert/strict";
import test from "node:test";
import type { SceneRow } from "./types.ts";
import {
  buildHyp3Jobs,
  buildReferencePairs,
  extractSentinel1Granules,
  INSAR_PRESETS,
  isSentinel1Granule,
  normalizeGranule,
} from "./insarWorkbenchLogic.ts";

const slcReference = "S1A_IW_SLC__1SDV_20240101T101121_20240101T101151_001234_001234_ABCD";
const slcSecondary = "S1A_IW_SLC__1SDV_20240113T101121_20240113T101151_001234_001234_ABCD";
const burstReference = "S1_001234_IW1_20240101T101121_VV_1234-5678-BURST";
const burstSecondary = "S1_001234_IW1_20240113T101121_VV_1234-5678-BURST";

test("Sentinel-1 granule validation normalizes archive suffixes and rejects unrelated IDs", () => {
  assert.equal(normalizeGranule(`  ${slcReference}.zip  `), slcReference);
  assert.equal(isSentinel1Granule(`${slcReference}.SAFE`), true);
  assert.equal(isSentinel1Granule(burstReference), true);
  assert.equal(isSentinel1Granule("S2A_MSIL1C_20240101T000000_N0000_R000_T00ABC"), false);
  assert.equal(isSentinel1Granule("not-a-granule"), false);
});

test("current Sentinel-1 search scenes bridge into unique valid granules", () => {
  const scenes = [
    { scene_id: slcReference, platform: "Sentinel-1A" },
    { scene_id: `${slcReference}.zip`, platform: "Sentinel-1A" },
    { scene_id: burstReference, platform: "Sentinel-1A" },
    { scene_id: "S2A_MSIL1C_20240101T000000_N0000_R000_T00ABC", platform: "Sentinel-2A" },
  ] as SceneRow[];
  assert.deepEqual(extractSentinel1Granules(scenes), [slcReference, burstReference]);
});

test("reference pairs and presets produce exact HyP3 serde payloads", () => {
  const pairs = buildReferencePairs([slcReference, slcSecondary, burstReference], slcReference);
  assert.deepEqual(pairs, [
    [slcReference, slcSecondary],
    [slcReference, burstReference],
  ]);

  const slcJobs = buildHyp3Jobs({
    batchName: "Landslide 2024",
    pairs: [[slcReference, slcSecondary]],
    settings: INSAR_PRESETS.standard,
  });
  assert.equal(slcJobs[0].job_type, "INSAR_GAMMA");
  assert.equal(slcJobs[0].name, "landslide-2024-20240101-20240113");
  assert.deepEqual(slcJobs[0].job_parameters, {
    granules: [slcReference, slcSecondary],
    looks: "20x4",
    phase_filter_parameter: 0.6,
    include_dem: true,
    include_inc_map: true,
    include_look_vectors: true,
    include_los_displacement: true,
    include_displacement_maps: false,
    include_wrapped_phase: false,
    apply_water_mask: true,
  });

  const burstJobs = buildHyp3Jobs({
    batchName: "burst-batch",
    pairs: [[burstReference, burstSecondary]],
    settings: INSAR_PRESETS.quick,
  });
  assert.equal(burstJobs[0].job_type, "INSAR_ISCE_BURST");
  assert.deepEqual(burstJobs[0].job_parameters, {
    granules: [burstReference, burstSecondary],
    looks: "10x2",
    apply_water_mask: false,
  });
});
