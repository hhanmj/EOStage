import assert from "node:assert/strict";
import test from "node:test";

import {
  canonicalNisarConcatFilename,
  canonicalNisarMosaicFilename,
  groupSamePassAdjacentFrames,
  parseNisarGranuleTokens,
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
