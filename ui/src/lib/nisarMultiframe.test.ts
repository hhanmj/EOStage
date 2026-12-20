import assert from "node:assert/strict";
import test from "node:test";

import {
  canonicalNisarConcatFilename,
  canonicalNisarMosaicFilename,
  extractValidatedCanonicalNisarId,
  findAmbiguousNisarFrameSlots,
  groupSamePassAdjacentFrames,
  groupSamePassAdjacentFramesWithAmbiguities,
  normalizeCanonicalNisarId,
  parseNisarGranuleTokens,
  resolveCanonicalNisarGranuleId,
} from "./nisarMultiframe.ts";

test("parseNisarGranuleTokens handles L-band and S-band granules", () => {
  const gslc =
    "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001.h5";
  const parsed = parseNisarGranuleTokens(gslc);
  assert.ok(parsed);
  assert.equal(parsed.band, "L");
  assert.equal(parsed.productLevel, "GSLC");
  assert.equal(parsed.productClass, "L2");
  assert.equal(parsed.cycle, 37);
  assert.equal(parsed.track, 163);
  assert.equal(parsed.direction, "D");
  assert.equal(parsed.frame, 73);
  assert.equal(parsed.polarizationMode, "DHDH");
  assert.equal(parsed.passDate, "20261206");
  assert.equal(parsed.isBhoonidhiSBand, false);

  const ssar =
    "NISAR_S1_PR_RSLC_029_053_A_140_2500_CRNA_A_20260831T053450_20260831T053520_P00500_N_P_I_001";
  const parsedS = parseNisarGranuleTokens(ssar);
  assert.ok(parsedS);
  assert.equal(parsedS.band, "S");
  assert.equal(parsedS.productClass, "L1");
  assert.equal(parsedS.isBhoonidhiSBand, true);
});

test("groupSamePassAdjacentFrames detects contiguous chains and splits gaps", () => {
  const ids = [
    "NISAR_L2_PR_GCOV_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001",
    "NISAR_L2_PR_GCOV_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001",
    "NISAR_L2_PR_GCOV_037_163_D_076_2005_DHDH_A_20261206T225928_20261206T230003_P05036_N_F_J_001",
  ];
  const groups = groupSamePassAdjacentFrames(ids);
  assert.equal(groups.length, 1);
  assert.deepEqual(groups[0].frames, [73, 74]);
  assert.equal(groups[0].frameSpanToken, "F073-074");
  assert.equal(groups[0].canSeamlessMosaic, true);
  assert.match(groups[0].canonicalMosaicFilename, /_F073-074_.*_MOSAIC_SUBSET\.h5$/);
});

test("canonicalNisarMosaicFilename preserves official NISAR tokens", () => {
  const lead =
    "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
  assert.equal(
    canonicalNisarMosaicFilename(lead, [73, 74]),
    "NISAR_L2_PR_GSLC_037_163_D_F073-074_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001_MOSAIC_SUBSET.h5",
  );
});

test("groupSamePassAdjacentFrames enables along-track concat for L1 RSLC and manifest-only for RIFG", () => {
  const f16 =
    "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001";
  const f17 =
    "NISAR_L1_PR_RSLC_037_112_A_017_4005_DHDH_A_20261206T225818_P05036_N_P_J_001";
  const groups = groupSamePassAdjacentFrames([f16, f17]);
  assert.equal(groups.length, 1);
  assert.equal(groups[0].productClass, "L1");
  assert.equal(groups[0].canSeamlessMosaic, false);
  assert.equal(groups[0].canAlongTrackConcat, true);
  assert.equal(
    groups[0].canonicalConcatFilename,
    canonicalNisarConcatFilename(f16, [16, 17]),
  );
  assert.match(groups[0].canonicalConcatFilename, /_F016-017_.*_CONCAT_SUBSET\.h5$/);

  const r1 =
    "NISAR_L1_PR_RIFG_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001";
  const r2 =
    "NISAR_L1_PR_RIFG_037_163_D_074_038_2005_SH_A_20261206T225818_20261206T225853_20261218T225818_20261218T225853_P05036_N_F_J_001";
  const rgroups = groupSamePassAdjacentFrames([r1, r2]);
  assert.equal(rgroups.length, 1);
  assert.equal(rgroups[0].canSeamlessMosaic, false);
  assert.equal(rgroups[0].canAlongTrackConcat, false);
});

test("bandwidth mismatch and ambiguous duplicate frames are strictly rejected for live S-Band IDs", () => {
  const f74_3700 =
    "NISAR_S1_PR_RSLC_032_077_D_074_3700_CRNA_A_20261005T131450_20261005T131527_P00500_M_F_I_001";
  const f75_3700 =
    "NISAR_S1_PR_RSLC_032_077_D_075_3700_CRNA_A_20261005T131523_20261005T131529_P00500_M_P_I_001";
  const f75_3700_v2 =
    "NISAR_S1_PR_RSLC_032_077_D_075_3700_CRNA_A_20261005T131523_20261005T131529_P00501_M_P_I_001";
  const f75_2500 =
    "NISAR_S1_PR_RSLC_032_077_D_075_2500_CRNA_A_20261005T131530_20261005T131600_P00500_M_P_I_001";
  const f76_2500 =
    "NISAR_S1_PR_RSLC_032_077_D_076_2500_CRNA_A_20261005T131557_20261005T131626_P00500_M_F_I_001";

  // Mismatched bandwidth pair cannot group.
  assert.equal(groupSamePassAdjacentFrames([f74_3700, f75_2500]).length, 0);

  // Full bandwidth transition splits cleanly into two groups.
  const split = groupSamePassAdjacentFramesWithAmbiguities([
    f74_3700,
    f75_2500,
    f75_3700,
    f76_2500,
  ]);
  assert.equal(split.ambiguousSlots.length, 0);
  assert.equal(split.groups.length, 2);
  assert.deepEqual(split.groups[0].frames, [75, 76]);
  assert.equal(split.groups[0].bandwidthOrMode, "2500");
  assert.deepEqual(split.groups[1].frames, [74, 75]);
  assert.equal(split.groups[1].bandwidthOrMode, "3700");

  // Exact duplicate stem deduplicates cleanly.
  const exact = groupSamePassAdjacentFramesWithAmbiguities([
    f74_3700,
    f75_3700,
    `${f75_3700}.h5`,
  ]);
  assert.equal(exact.ambiguousSlots.length, 0);
  assert.equal(exact.groups.length, 1);

  // Distinct conflicting versions on frame 75 are flagged and excluded.
  const conflict = groupSamePassAdjacentFramesWithAmbiguities([
    f74_3700,
    f75_3700,
    f75_3700_v2,
  ]);
  assert.equal(conflict.groups.length, 0);
  assert.equal(conflict.ambiguousSlots.length, 1);
  assert.equal(conflict.ambiguousSlots[0].frame, 75);
  assert.equal(findAmbiguousNisarFrameSlots([f74_3700, f75_3700, f75_3700_v2]).length, 1);
});

test("normalizeCanonicalNisarId and resolveCanonicalNisarGranuleId unwrap Bhoonidhi S-Band IDs", () => {
  const bare =
    "NISAR_S1_PR_RSLC_032_077_D_074_3700_CRNA_A_20261005T131450_20261005T131527_P00500_M_F_I_001";
  assert.equal(normalizeCanonicalNisarId(`bhoonidhi:${bare}`), bare);
  assert.equal(normalizeCanonicalNisarId(`isro.nrsc.bhoonidhi/${bare}.zip`), bare);
  assert.equal(
    resolveCanonicalNisarGranuleId({
      scene_id: "opaque-bhoonidhi-item-001",
      native_metadata: { properties: { ID: `bhoonidhi:${bare}` } },
    }),
    bare,
  );
  assert.equal(
    resolveCanonicalNisarGranuleId({
      scene_id: "opaque-bhoonidhi-item-002",
      product_id: `isro.nrsc.bhoonidhi/${bare}_SUBSET.h5`,
    }),
    bare,
  );
  // URL query strings & fragments are stripped and never parsed or leaked.
  assert.equal(
    extractValidatedCanonicalNisarId({
      scene_id: "bhoonidhi-opaque-003",
      assets: [{ url: `https://bhoonidhi.nrsc.gov.in/stac/${bare}.h5?token=SECRET#frag` }],
    }),
    bare,
  );
  assert.equal(
    extractValidatedCanonicalNisarId({
      scene_id: "bhoonidhi-opaque-004",
      assets: [{ url: `https://bhoonidhi.nrsc.gov.in/download?id=${bare}&token=SECRET` }],
    }),
    null,
  );
});
