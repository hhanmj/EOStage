import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  C_BAND_MAX_GRADIENT_CM_PER_PX,
  INSAR_STUDY_AREA_PRESETS_FALLBACK,
  L_BAND_MAX_GRADIENT_CM_PER_PX,
  computePresetParameterDiff,
  evaluateInsarPresetRedlines,
  evaluatePresetDrift,
  formatPresetOverrideLabel,
  getAllPresetCitations,
  getBandAdaptation,
  getEffectivePresetMintPyForBand,
  getInsarStudyAreaPresetById,
  hydrateInsarStudyAreaPreset,
  isValidStepFuncDateInput,
  listInsarStudyAreaPresets,
  normalizeStepFuncDateForMintpy,
  type InsarRadarBand,
  type InsarStudyAreaPresetId,
} from './insarEmpiricalPresets.ts';
import { MESSAGES } from '../i18n/locales.ts';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const RUST_PRESETS_PATH = path.resolve(
  __dirname,
  '../../../src-tauri/src/insar_presets.rs',
);
const CONTRACT_PRESETS_PATH = path.resolve(
  __dirname,
  '../../../contracts/v3/insar-scenario-presets.v1.json',
);

const EXPECTED_IDS: InsarStudyAreaPresetId[] = [
  'urban_subsidence',
  'alpine_vegetated_landslide',
  'mining_large_gradient_collapse',
  'volcanic_deformation',
  'permafrost_seasonal_freeze_thaw',
  'earthquake_co_postseismic',
];

test('fallback contains all 6 study-area presets in canonical order', () => {
  assert.equal(INSAR_STUDY_AREA_PRESETS_FALLBACK.length, 6);
  assert.deepEqual(
    INSAR_STUDY_AREA_PRESETS_FALLBACK.map((p) => p.id),
    EXPECTED_IDS,
  );
  for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
    assert.ok(preset.labelZh.length > 0);
    assert.ok(preset.labelEn.length > 0);
    assert.ok(preset.forbiddenConfigs.length > 0);
    assert.ok(preset.citations.length > 0);
    assert.equal(preset.cBandAdaptation.maxPhaseGradientCmPerPx, C_BAND_MAX_GRADIENT_CM_PER_PX);
    assert.equal(preset.lBandAdaptation.maxPhaseGradientCmPerPx, L_BAND_MAX_GRADIENT_CM_PER_PX);
    assert.ok(
      preset.lBandAdaptation.unwrapConnCompMinArea80m <
        preset.lBandAdaptation.unwrapConnCompMinArea40m,
      `${preset.id} 80m GUNW minArea must be smaller than 40m threshold`,
    );
  }
});

test('TypeScript fallback stays in parity with Slice 1 JSON contract or legacy Rust SSOT', () => {
  if (fs.existsSync(CONTRACT_PRESETS_PATH)) {
    const contract = JSON.parse(fs.readFileSync(CONTRACT_PRESETS_PATH, 'utf8')) as {
      physicalConstants: {
        cBandWavelengthM: number;
        lBandWavelengthM: number;
        cBandMaxGradientCmPerPx: number;
        lBandMaxGradientCmPerPx: number;
      };
      scenarios: Array<Record<string, unknown> & { id: InsarStudyAreaPresetId; citations: Array<{ label: string; url: string }> }>;
    };
    assert.equal(contract.physicalConstants.cBandMaxGradientCmPerPx, C_BAND_MAX_GRADIENT_CM_PER_PX);
    assert.equal(contract.physicalConstants.lBandMaxGradientCmPerPx, L_BAND_MAX_GRADIENT_CM_PER_PX);
    assert.equal(INSAR_STUDY_AREA_PRESETS_FALLBACK.length, contract.scenarios.length);

    for (let i = 0; i < contract.scenarios.length; i += 1) {
      const expected = contract.scenarios[i];
      const actual = INSAR_STUDY_AREA_PRESETS_FALLBACK[i];
      assert.equal(actual.id, expected.id);
      assert.equal(actual.labelZh, expected.labelZh);
      assert.equal(actual.labelEn, expected.labelEn);
      assert.equal(actual.labelJa, expected.labelJa);
      assert.equal(actual.summary, expected.summary);
      assert.equal(actual.recommendedSop, expected.recommendedSop);
      assert.equal(actual.workflowMode, expected.workflowMode);
      assert.deepEqual(actual.recommendedSensors, expected.recommendedSensors);
      assert.deepEqual(actual.typicalRegions, expected.typicalRegions);
      assert.deepEqual(actual.mintpy, expected.mintpy);
      assert.deepEqual(actual.hyp3, expected.hyp3);
      assert.deepEqual(actual.dinsarPreset ?? null, expected.dinsarPreset ?? null);
      assert.deepEqual(actual.cBandAdaptation, expected.cBandAdaptation);
      assert.deepEqual(actual.lBandAdaptation, expected.lBandAdaptation);
      assert.deepEqual(actual.validityBoundaries, expected.validityBoundaries);
      assert.deepEqual(actual.failureWarnings, expected.failureWarnings);
      assert.deepEqual(actual.forbiddenConfigs, expected.forbiddenConfigs);
      assert.equal(actual.physicsRationale, expected.physicsRationale);
      assert.deepEqual(
        getAllPresetCitations(actual).map((c) => ({ label: c.label, url: c.url })),
        expected.citations.map((c) => ({ label: c.label, url: c.url })),
      );
    }
    return;
  }

  const rustSrc = fs.readFileSync(RUST_PRESETS_PATH, 'utf8');

  // Verify physics constants match Rust SSOT.
  assert.match(rustSrc, /C_BAND_MAX_GRADIENT_CM_PER_PX:\s*f64\s*=\s*1\.38;/);
  assert.match(rustSrc, /L_BAND_MAX_GRADIENT_CM_PER_PX:\s*f64\s*=\s*5\.96;/);

  const ID_TO_VARIANT: Record<InsarStudyAreaPresetId, string> = {
    urban_subsidence: 'UrbanSubsidence',
    alpine_vegetated_landslide: 'AlpineVegetatedLandslide',
    mining_large_gradient_collapse: 'MiningLargeGradientCollapse',
    volcanic_deformation: 'VolcanicDeformation',
    permafrost_seasonal_freeze_thaw: 'PermafrostSeasonalFreezeThaw',
    earthquake_co_postseismic: 'EarthquakeCoPostseismic',
  };

  // Slice each preset's Rust match arm individually so cross-preset swaps cannot hide.
  const fnStart = rustSrc.indexOf('pub fn get_insar_study_area_preset');
  const fnEnd = rustSrc.indexOf('fn ensure_no_cfg_injection');
  assert.ok(fnStart >= 0 && fnEnd > fnStart, 'Rust preset match block not found');
  const matchBlock = rustSrc.slice(fnStart, fnEnd);

  const armSlices = new Map<string, string>();
  const armHeaderRe = /InsarStudyAreaPresetId::([A-Za-z]+)\s*=>\s*InsarEmpiricalPresetSpec\s*\{/g;
  const matches = [...matchBlock.matchAll(armHeaderRe)];
  assert.equal(matches.length, 6, 'Expected exactly 6 preset match arms in Rust SSOT');

  for (let i = 0; i < matches.length; i += 1) {
    const variant = matches[i][1];
    const startIdx = matches[i].index ?? 0;
    const endIdx = i + 1 < matches.length ? (matches[i + 1].index ?? matchBlock.length) : matchBlock.length;
    armSlices.set(variant, matchBlock.slice(startIdx, endIdx));
  }

  for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
    const variant = ID_TO_VARIANT[preset.id];
    const arm = armSlices.get(variant);
    assert.ok(arm, `Missing Rust match arm for ${preset.id} (${variant})`);

    // Descriptive & metadata strings must match inside THIS preset's arm verbatim.
    for (const text of [
      preset.labelZh,
      preset.labelEn,
      preset.summary,
      preset.recommendedSop,
      preset.physicsRationale,
      preset.cBandAdaptation.notes,
      preset.lBandAdaptation.notes,
      ...preset.recommendedSensors,
      ...preset.typicalRegions,
      ...preset.forbiddenConfigs,
      ...preset.cBandAdaptation.sensorExamples,
      ...preset.lBandAdaptation.sensorExamples,
    ]) {
      assert.ok(
        arm.includes(JSON.stringify(text)),
        `Rust arm ${variant} missing verbatim string for ${preset.id}: ${text}`,
      );
    }

    // Per-preset citation labels and URLs must match inside THIS preset's arm.
    for (const citation of preset.citations) {
      assert.equal(
        typeof citation.label,
        'string',
        `Citation label must be a string for ${preset.id}`,
      );
      assert.ok(
        citation.label.length > 0,
        `Citation label must be non-empty for ${preset.id}`,
      );
      assert.ok(
        !('title' in citation),
        `Citation must use 'label', not 'title', for ${preset.id}`,
      );
      assert.ok(
        arm.includes(JSON.stringify(citation.label)),
        `Rust arm ${variant} missing citation label for ${preset.id}: ${citation.label}`,
      );
      assert.ok(
        arm.includes(JSON.stringify(citation.url)),
        `Rust arm ${variant} missing citation URL for ${preset.id}: ${citation.url}`,
      );
    }

    // Key numeric & algorithmic parameters must match inside THIS preset's arm.
    assert.ok(
      arm.includes(`tropo_method: ${JSON.stringify(preset.mintpy.tropoMethod)}`),
      `Rust arm ${variant} tropo_method mismatch`,
    );
    assert.ok(
      arm.includes(`deramp: ${JSON.stringify(preset.mintpy.deramp)}`),
      `Rust arm ${variant} deramp mismatch`,
    );
    assert.ok(
      arm.includes(`unwrap_error_method: ${JSON.stringify(preset.mintpy.unwrapErrorMethod)}`),
      `Rust arm ${variant} unwrap_error_method mismatch`,
    );
    assert.match(
      arm,
      new RegExp(`unwrap_conn_comp_min_area:\\s*${preset.mintpy.unwrapConnCompMinArea}(?:\\.0)?,`),
      `Rust arm ${variant} unwrap_conn_comp_min_area mismatch`,
    );
    assert.match(
      arm,
      new RegExp(`unwrap_conn_comp_min_area_80m:\\s*${preset.lBandAdaptation.unwrapConnCompMinArea80m}(?:\\.0)?,`),
      `Rust arm ${variant} unwrap_conn_comp_min_area_80m mismatch`,
    );
    assert.match(
      arm,
      new RegExp(`min_temp_coh:\\s*${preset.mintpy.minTempCoh.toFixed(2).replace(/0$/, '0?')},`),
      `Rust arm ${variant} min_temp_coh mismatch`,
    );
  }
});

test('listInsarStudyAreaPresets uses IPC when available and falls back safely on error', async () => {
  const customSubset = [INSAR_STUDY_AREA_PRESETS_FALLBACK[0]];
  const fromIpc = await listInsarStudyAreaPresets(async (cmd) => {
    assert.equal(cmd, 'list_insar_study_area_presets');
    return customSubset as never;
  });
  assert.equal(fromIpc.length, 1);
  assert.equal(fromIpc[0].id, 'urban_subsidence');

  const fromFallback = await listInsarStudyAreaPresets(async () => {
    throw new Error('IPC unavailable');
  });
  assert.equal(fromFallback.length, 6);
  assert.notEqual(fromFallback[0], INSAR_STUDY_AREA_PRESETS_FALLBACK[0]);
});

test('evaluatePresetDrift and formatPresetOverrideLabel track custom overrides', () => {
  const quake = getInsarStudyAreaPresetById('earthquake_co_postseismic');
  assert.ok(quake);
  assert.equal(quake.mintpy.deramp, 'no');
  assert.equal(quake.mintpy.solidEarthTides, true);

  const cleanDrift = evaluatePresetDrift(quake, {
    deramp: 'no',
    tropoMethod: 'pyaps',
    minTempCoh: 0.65,
  });
  assert.equal(cleanDrift.hasOverrides, false);
  assert.deepEqual(cleanDrift.overriddenKeys, []);
  assert.equal(formatPresetOverrideLabel(quake, cleanDrift, 'zh'), quake.labelZh);
  assert.equal(formatPresetOverrideLabel(quake, cleanDrift, 'en'), quake.labelEn);

  const modifiedDrift = evaluatePresetDrift(quake, {
    deramp: 'linear',
    minTempCoh: 0.5,
  });
  assert.equal(modifiedDrift.hasOverrides, true);
  assert.deepEqual(modifiedDrift.overriddenKeys, ['deramp', 'minTempCoh']);
  assert.equal(
    formatPresetOverrideLabel(quake, modifiedDrift, 'zh'),
    `${quake.labelZh} (已自定义 2 项)`,
  );
  assert.equal(
    formatPresetOverrideLabel(quake, modifiedDrift, 'en'),
    `${quake.labelEn} (Custom: 2 overrides)`,
  );
});

test('evaluateInsarPresetRedlines catches coseismic/volcano/permafrost deramp, height_correlation, and NISAR L-band rules', () => {
  const c = evaluateInsarPresetRedlines({
    presetId: 'earthquake_co_postseismic', deramp: 'linear', tropoMethod: 'pyaps',
    topographicResidual: true, topographicResidualStepFuncDate: '',
  });
  assert.ok(c.some((w) => w.code === 'coseismic_deramp' && w.severity === 'error'));
  assert.ok(c.some((w) => w.code === 'coseismic_missing_step_date'));

  const v = evaluateInsarPresetRedlines({
    presetId: 'volcanic_deformation', deramp: 'quadratic', tropoMethod: 'height_correlation',
    topographicResidual: true, topographicResidualStepFuncDate: '20240501',
  });
  assert.ok(v.some((w) => w.code === 'volcano_deramp' && w.severity === 'warning'));
  assert.ok(v.some((w) => w.code === 'tropo_height_correlation_bias'));
  assert.ok(!v.some((w) => w.code === 'coseismic_missing_step_date'));

  const n = evaluateInsarPresetRedlines({
    presetId: 'urban_subsidence', deramp: 'linear', tropoMethod: 'pyaps',
    sourceKind: 'nisar_gunw', nisarApplyIonosphere: false,
  });
  assert.ok(n.some((w) => w.code === 'l_band_ionosphere_off' && w.severity === 'warning'));
  assert.ok(n.some((w) => w.code === 'nisar_zero_redundancy_coh' && w.severity === 'info'));

  const m = evaluateInsarPresetRedlines({
    presetId: 'mining_large_gradient_collapse', unwrapErrorMethod: 'bridging+phase_closure',
  });
  assert.ok(m.some((w) => w.code === 'mining_phase_closure_low_redundancy'));

  // Alias normalization: bridging_phase_closure matches bridging+phase_closure in both redlines and drift
  const mAlias = evaluateInsarPresetRedlines({
    presetId: 'mining_large_gradient_collapse', unwrapErrorMethod: 'bridging_phase_closure',
  });
  assert.ok(mAlias.some((w) => w.code === 'mining_phase_closure_low_redundancy'));
  const urban = getInsarStudyAreaPresetById('urban_subsidence')!;
  const aliasDrift = evaluatePresetDrift(urban, { unwrapErrorMethod: 'bridging_phase_closure' });
  assert.equal(aliasDrift.hasOverrides, false);

  // NISAR avgSpatialCoh suppresses nisar_zero_redundancy_coh info advisory
  const nFixed = evaluateInsarPresetRedlines({
    presetId: 'urban_subsidence', deramp: 'linear', tropoMethod: 'pyaps',
    sourceKind: 'nisar_gunw', nisarApplyIonosphere: true, inversionMaskDataset: 'avgSpatialCoh',
  });
  assert.ok(!nFixed.some((w) => w.code === 'nisar_zero_redundancy_coh'));
  assert.ok(!nFixed.some((w) => w.code === 'l_band_ionosphere_off'));

  // Malformed stepFuncDate raises blocking invalid_step_func_date error
  const badDate = evaluateInsarPresetRedlines({
    presetId: 'earthquake_co_postseismic', deramp: 'no', tropoMethod: 'pyaps',
    topographicResidual: true, topographicResidualStepFuncDate: '2024-05-01,bad',
  });
  assert.ok(badDate.some((w) => w.code === 'invalid_step_func_date' && w.severity === 'error'));
});

test('normalizeStepFuncDateForMintpy and isValidStepFuncDateInput enforce strict MintPy date syntax and 1990..=2100 bounds', () => {
  assert.equal(normalizeStepFuncDateForMintpy(''), null);
  assert.equal(normalizeStepFuncDateForMintpy('   '), null);
  assert.equal(isValidStepFuncDateInput(''), true);
  assert.equal(isValidStepFuncDateInput('   '), true);

  assert.equal(normalizeStepFuncDateForMintpy('2023-02-06'), '20230206');
  assert.equal(normalizeStepFuncDateForMintpy('20230206, 2023-02-20'), '20230206,20230220');
  assert.equal(normalizeStepFuncDateForMintpy('20230206T0117'), '20230206T0117');
  assert.equal(isValidStepFuncDateInput('2023-02-06'), true);
  assert.equal(isValidStepFuncDateInput('20230206, 2023-02-20'), true);
  assert.equal(isValidStepFuncDateInput('20230206T0117'), true);

  for (const bad of ['1989-12-31', '2023-2-6', '20230230', '\n', '20230206\n', '20230206,', '20230-206']) {
    assert.equal(normalizeStepFuncDateForMintpy(bad), null, `expected null for ${JSON.stringify(bad)}`);
    assert.equal(isValidStepFuncDateInput(bad), false, `expected invalid for ${JSON.stringify(bad)}`);
  }
});

test('evaluatePresetDrift aligns inversionMaskDataset baseline to avgSpatialCoh for NISAR L-band stacks across all 6 presets', () => {
  for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
    const nisarDrift = evaluatePresetDrift(
      preset,
      {
        networkMinCoherence: preset.mintpy.networkMinCoherence,
        solidEarthTides: preset.mintpy.solidEarthTides,
        deramp: preset.mintpy.deramp,
        topographicResidual: preset.mintpy.topographicResidual,
        tropoMethod: preset.mintpy.tropoMethod,
        unwrapErrorMethod: preset.mintpy.unwrapErrorMethod,
        inversionWeightFunc: preset.mintpy.inversionWeightFunc,
        inversionMaskDataset: 'avgSpatialCoh',
        inversionMaskThreshold: preset.mintpy.inversionMaskThreshold,
      },
      'nisar_gunw',
    );
    assert.equal(nisarDrift.hasOverrides, false, `expected 0 drift for NISAR preset ${preset.id}`);
    assert.deepEqual(nisarDrift.overriddenKeys, []);

    const modifiedNisar = evaluatePresetDrift(
      preset,
      { inversionMaskDataset: 'coherence' },
      'nisar_gunw',
    );
    assert.equal(modifiedNisar.hasOverrides, true);
    assert.deepEqual(modifiedNisar.overriddenKeys, ['inversionMaskDataset']);
  }
});

test('all 6 presets include Slice 1 metadata (labelJa, workflowMode, validityBoundaries, failureWarnings, citations)', () => {
  for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
    assert.ok(preset.labelJa.trim().length > 0, `${preset.id} missing labelJa`);
    assert.ok(
      preset.workflowMode === 'mintpy_sbas' ||
        preset.workflowMode === 'dinsar_single_pair_or_mintpy_postseismic',
      `${preset.id} unexpected workflowMode ${preset.workflowMode}`,
    );
    assert.ok(preset.validityBoundaries.length >= 2, `${preset.id} needs validityBoundaries`);
    assert.ok(preset.failureWarnings.length >= 2, `${preset.id} needs failureWarnings`);
    const allCitations = getAllPresetCitations(preset);
    assert.ok(allCitations.length >= preset.citations.length);
    assert.equal(new Set(allCitations.map((c) => c.url)).size, allCitations.length);
  }
  const quake = getInsarStudyAreaPresetById('earthquake_co_postseismic')!;
  assert.equal(quake.workflowMode, 'dinsar_single_pair_or_mintpy_postseismic');
  assert.ok(quake.dinsarPreset !== null);
  const mining = getInsarStudyAreaPresetById('mining_large_gradient_collapse')!;
  assert.ok(mining.dinsarPreset !== null);
});

test('computePresetParameterDiff produces deterministic diffs across all 6 scenarios x C/L-band', () => {
  const bands: InsarRadarBand[] = ['c_band', 'l_band'];
  for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
    for (const band of bands) {
      const target = getEffectivePresetMintPyForBand(preset, band);
      const adaptation = getBandAdaptation(preset, band);
      assert.equal(target.networkTempBaseMax, adaptation.networkTempBaseMaxDays);
      assert.equal(target.networkPerpBaseMax, adaptation.networkPerpBaseMaxM);
      assert.equal(target.ionosphericDelayMethod, adaptation.ionosphericDelayMethod);
      assert.equal(target.minTempCoh, adaptation.minTempCoh);

      const cleanDiff = computePresetParameterDiff(
        {
          ...target,
          stepFuncDate: preset.mintpy.promptStepFuncDate ? '20250107' : '',
          hyp3Looks: preset.hyp3.looks,
          hyp3PhaseFilter: preset.hyp3.phaseFilterParameter,
        },
        preset,
        band,
      );
      assert.equal(cleanDiff.presetId, preset.id);
      assert.equal(cleanDiff.band, band);
      assert.equal(
        cleanDiff.changedCount,
        0,
        `expected 0 changes for aligned ${preset.id}/${band}, got ${JSON.stringify(cleanDiff.rows.filter((r) => r.changed))}`,
      );
      assert.equal(
        cleanDiff.guardrailCount,
        0,
        `expected 0 guardrails for aligned ${preset.id}/${band}, got ${JSON.stringify(cleanDiff.rows.filter((r) => r.severity === 'guardrail'))}`,
      );
    }
  }
});

test('computePresetParameterDiff highlights physical redline guardrails accurately', () => {
  // 1. Volcanic height_correlation prohibition + deramp warning ONLY on quadratic (linear default stays clean)
  const volcano = getInsarStudyAreaPresetById('volcanic_deformation')!;
  const volcanoLinearClean = computePresetParameterDiff(
    { ...volcano.mintpy, stepFuncDate: '20240501' },
    volcano,
    'c_band',
  );
  assert.equal(volcanoLinearClean.guardrailCount, 0);
  assert.equal(
    evaluateInsarPresetRedlines({
      presetId: 'volcanic_deformation',
      deramp: 'linear',
      tropoMethod: 'pyaps',
      topographicResidual: true,
      topographicResidualStepFuncDate: '20240501',
    }).length,
    0,
  );
  const volcanoDiff = computePresetParameterDiff(
    { tropoMethod: 'height_correlation', deramp: 'quadratic', topographicResidual: true, stepFuncDate: '' },
    volcano,
    'c_band',
  );
  const vTropo = volcanoDiff.rows.find((r) => r.parameter === 'tropoMethod');
  assert.ok(vTropo && vTropo.changed && vTropo.severity === 'guardrail' && vTropo.rationaleKey === 'tropoHeightCorrGuard');
  const vDeramp = volcanoDiff.rows.find((r) => r.parameter === 'deramp');
  assert.ok(vDeramp && vDeramp.severity === 'guardrail' && vDeramp.rationaleKey === 'volcanoDerampGuard');
  assert.ok(volcanoDiff.rows.some((r) => r.parameter === 'stepFuncDate' && r.severity === 'guardrail'));

  // 2. Urban height_correlation prohibition
  const urban = getInsarStudyAreaPresetById('urban_subsidence')!;
  const urbanDiff = computePresetParameterDiff({ tropoMethod: 'height_correlation' }, urban, 'c_band');
  assert.ok(urbanDiff.rows.some((r) => r.parameter === 'tropoMethod' && r.severity === 'guardrail' && r.rationaleKey === 'tropoHeightCorrGuard'));

  // 3. Coseismic deramp=linear prohibition + L-band split_spectrum ionosphere guardrail
  const quake = getInsarStudyAreaPresetById('earthquake_co_postseismic')!;
  const quakeDiff = computePresetParameterDiff(
    { deramp: 'linear', ionosphericDelayMethod: 'no', topographicResidual: true, stepFuncDate: '' },
    quake,
    'l_band',
  );
  assert.ok(quakeDiff.rows.some((r) => r.parameter === 'deramp' && r.severity === 'guardrail' && r.rationaleKey === 'coseismicDerampGuard'));
  assert.ok(quakeDiff.rows.some((r) => r.parameter === 'ionosphericDelayMethod' && r.severity === 'guardrail' && r.rationaleKey === 'bandIonoSplitSpectrum'));
  assert.ok(quakeDiff.hasGuardrailChanges);

  // 4. Mining lambda/4 gradient aliasing warning + phase_closure low-redundancy guardrail
  const mining = getInsarStudyAreaPresetById('mining_large_gradient_collapse')!;
  const miningCDiff = computePresetParameterDiff(
    { networkTempBaseMax: 48, unwrapErrorMethod: 'bridging+phase_closure' },
    mining,
    'c_band',
  );
  const mTempC = miningCDiff.rows.find((r) => r.parameter === 'networkTempBaseMax');
  assert.ok(mTempC && mTempC.changed && mTempC.severity === 'guardrail' && mTempC.rationaleValues?.limit === 1.38);
  assert.ok(miningCDiff.rows.some((r) => r.parameter === 'unwrapErrorMethod' && r.severity === 'guardrail' && r.rationaleKey === 'miningPhaseClosureGuard'));
  const miningLDiff = computePresetParameterDiff({ networkTempBaseMax: 60 }, mining, 'l_band');
  const mTempL = miningLDiff.rows.find((r) => r.parameter === 'networkTempBaseMax');
  assert.ok(mTempL && mTempL.rationaleValues?.limit === 5.96);

  // 5. Alpine shadowMask=false guardrail
  const alpine = getInsarStudyAreaPresetById('alpine_vegetated_landslide')!;
  const alpineDiff = computePresetParameterDiff({ shadowMask: false }, alpine, 'c_band');
  assert.ok(alpineDiff.rows.some((r) => r.parameter === 'shadowMask' && r.severity === 'guardrail' && r.rationaleKey === 'alpineShadowMaskRequired'));

  // 6. Permafrost deramp & winter-bridge cap guardrails
  const permafrost = getInsarStudyAreaPresetById('permafrost_seasonal_freeze_thaw')!;
  const permafrostDiff = computePresetParameterDiff({ deramp: 'linear', networkTempBaseMax: 60 }, permafrost, 'c_band');
  assert.ok(permafrostDiff.rows.some((r) => r.parameter === 'deramp' && r.severity === 'guardrail' && r.rationaleKey === 'permafrostDerampGuard'));
  assert.ok(permafrostDiff.rows.some((r) => r.parameter === 'networkTempBaseMax' && r.severity === 'guardrail' && r.rationaleKey === 'permafrostWinterBridgeInfo'));

  // 7. Unwrap alias normalization yields changed=false
  const aliasDiff = computePresetParameterDiff({ unwrapErrorMethod: 'bridging_phase_closure' }, urban, 'c_band');
  const unwrapRow = aliasDiff.rows.find((r) => r.parameter === 'unwrapErrorMethod');
  assert.ok(unwrapRow && unwrapRow.changed === false);
});

test('P0-1: listInsarStudyAreaPresets hydrates partial legacy IPC payloads safely and supports dinsar_single_pair', async () => {
  const urbanBase = getInsarStudyAreaPresetById('urban_subsidence')!;
  const miningBase = getInsarStudyAreaPresetById('mining_large_gradient_collapse')!;
  const legacyPayload = [
    {
      id: urbanBase.id,
      labelZh: urbanBase.labelZh,
      labelEn: urbanBase.labelEn,
      summary: urbanBase.summary,
      recommendedSop: urbanBase.recommendedSop,
      recommendedSensors: urbanBase.recommendedSensors,
      typicalRegions: urbanBase.typicalRegions,
      mintpy: urbanBase.mintpy,
      hyp3: urbanBase.hyp3,
      cBandAdaptation: urbanBase.cBandAdaptation,
      lBandAdaptation: urbanBase.lBandAdaptation,
      forbiddenConfigs: urbanBase.forbiddenConfigs,
      physicsRationale: urbanBase.physicsRationale,
      citations: urbanBase.citations,
    },
    {
      ...miningBase,
      workflowMode: 'dinsar_single_pair' as const,
      dinsarPreset: undefined,
      validityBoundaries: undefined,
      failureWarnings: undefined,
      labelJa: undefined,
    },
  ];
  const hydrated = await listInsarStudyAreaPresets(async () => legacyPayload as never);
  assert.equal(hydrated.length, 2);
  assert.equal(hydrated[0].labelJa, urbanBase.labelJa);
  assert.equal(hydrated[0].workflowMode, urbanBase.workflowMode);
  assert.equal(hydrated[0].validityBoundaries.length, urbanBase.validityBoundaries.length);
  assert.equal(hydrated[0].failureWarnings.length, urbanBase.failureWarnings.length);
  assert.equal(getAllPresetCitations(hydrated[0]).length, getAllPresetCitations(urbanBase).length);
  assert.equal(hydrated[1].workflowMode, 'dinsar_single_pair');
  assert.deepEqual(hydrated[1].dinsarPreset, miningBase.dinsarPreset);
  assert.equal(hydrated[1].validityBoundaries.length, miningBase.validityBoundaries.length);
  assert.equal(hydrated[1].failureWarnings.length, miningBase.failureWarnings.length);

  // Direct helper test when citations are omitted completely
  const minimal = hydrateInsarStudyAreaPreset({ id: 'volcanic_deformation' });
  assert.ok(minimal.validityBoundaries.length > 0);
  assert.ok(minimal.failureWarnings.length > 0);
  assert.ok(minimal.citations.length > 0);
});

test('P1-2 & P1-3 & P2-2: no phantom C-band iono diff, empty-string sentinel normalization, 3 new keys, mining baseline rules, and ja override label', () => {
  const urban = getInsarStudyAreaPresetById('urban_subsidence')!;
  const cTarget = getEffectivePresetMintPyForBand(urban, 'c_band');

  // C-band with nisarApplyIonosphere=true MUST NOT emit phantom ionosphericDelayMethod diff
  const { ionosphericDelayMethod: _omitIono, ...cTargetWithoutIono } = cTarget;
  const cNoPhantom = computePresetParameterDiff(
    { ...cTargetWithoutIono, sourceKind: 'hyp3', nisarApplyIonosphere: true },
    urban,
    'c_band',
  );
  assert.equal(cNoPhantom.rows.some((r) => r.parameter === 'ionosphericDelayMethod'), false);
  assert.equal(cNoPhantom.changedCount, 0);
  const cExplicitIono = computePresetParameterDiff(
    { ...cTarget, sourceKind: 'hyp3', nisarApplyIonosphere: true },
    urban,
    'c_band',
  );
  assert.equal(cExplicitIono.rows.find((r) => r.parameter === 'ionosphericDelayMethod')?.changed, false);
  assert.equal(cExplicitIono.changedCount, 0);

  // Empty strings / "none" / null normalize to "no" without false Off -> Off diffs
  const emptySentinelDiff = computePresetParameterDiff(
    {
      timeFuncPeriodic: '',
      unwrapErrorRamp: '',
      tropoMethod: 'none',
      deramp: '',
      inversionMaskDataset: '',
    },
    getInsarStudyAreaPresetById('earthquake_co_postseismic')!,
    'c_band',
  );
  for (const key of ['timeFuncPeriodic', 'deramp', 'inversionMaskDataset'] as const) {
    const row = emptySentinelDiff.rows.find((r) => r.parameter === key);
    assert.ok(row, `expected row for ${key}`);
    assert.equal(row.changed, false, `expected no false Off->Off diff for ${key}`);
  }
  const emptyDrift = evaluatePresetDrift(
    urban,
    { unwrapErrorRamp: '', inversionMaskDataset: '', inversionWeightFunc: '' },
    'hyp3',
  );
  assert.equal(emptyDrift.overriddenKeys.includes('unwrapErrorRamp'), false);
  assert.equal(emptyDrift.overriddenKeys.includes('inversionMaskDataset'), false);
  assert.equal(emptyDrift.overriddenKeys.includes('inversionWeightFunc'), true);

  // 3 newly wired comparison keys: referenceMinCoherence, topographicResidualPolyOrder, residualRmsCutoff
  const mining = getInsarStudyAreaPresetById('mining_large_gradient_collapse')!;
  const threeKeysDiff = computePresetParameterDiff(
    {
      referenceMinCoherence: 0.7,
      topographicResidualPolyOrder: 1,
      residualRmsCutoff: 3.0,
    },
    mining,
    'c_band',
  );
  assert.equal(threeKeysDiff.rows.find((r) => r.parameter === 'referenceMinCoherence')?.changed, true);
  assert.equal(threeKeysDiff.rows.find((r) => r.parameter === 'topographicResidualPolyOrder')?.changed, true);
  assert.equal(threeKeysDiff.rows.find((r) => r.parameter === 'residualRmsCutoff')?.changed, true);

  // Mining baseline severity rules: shorter (12 d < 24 d) is info; unrestricted (null) and longer (36 d) are guardrail; undefined is deterministic info
  const mShorter = computePresetParameterDiff({ networkTempBaseMax: 12 }, mining, 'c_band');
  assert.equal(mShorter.rows.find((r) => r.parameter === 'networkTempBaseMax')?.severity, 'info');
  const mUnrestricted = computePresetParameterDiff({ networkTempBaseMax: null }, mining, 'c_band');
  assert.equal(mUnrestricted.rows.find((r) => r.parameter === 'networkTempBaseMax')?.severity, 'guardrail');
  const mLonger = computePresetParameterDiff({ networkTempBaseMax: 36 }, mining, 'c_band');
  assert.equal(mLonger.rows.find((r) => r.parameter === 'networkTempBaseMax')?.severity, 'guardrail');
  const mUndefined = computePresetParameterDiff({}, mining, 'c_band');
  assert.equal(mUndefined.rows.find((r) => r.parameter === 'networkTempBaseMax')?.rationaleKey, 'miningAliasingGuard');

  // P2-2: formatPresetOverrideLabel supports zh, zh-CN, en, ja and matches ja/insarPresets.ts
  const drift = evaluatePresetDrift(mining, { deramp: 'quadratic' });
  assert.equal(formatPresetOverrideLabel(mining, drift, 'ja'), `${mining.labelJa} (カスタム: 1 件)`);
  assert.equal(formatPresetOverrideLabel(mining, drift, 'zh-CN'), `${mining.labelZh} (已自定义 1 项)`);
  assert.equal(
    MESSAGES.ja.insarPresets.scenarios.mining_large_gradient_collapse.label,
    mining.labelJa,
  );
});

test('insarPresets i18n namespace has 3-locale parity across all scenarios, boundaries, warnings, and diff keys', () => {
  for (const locale of ['zh-CN', 'en', 'ja'] as const) {
    const ns = MESSAGES[locale].insarPresets;
    assert.ok(ns, `missing insarPresets namespace for ${locale}`);
    for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
      const scenarioCopy = ns.scenarios[preset.id];
      assert.ok(scenarioCopy.label.trim().length > 0, `${locale} missing scenario label ${preset.id}`);
      assert.ok(scenarioCopy.summary.trim().length > 0, `${locale} missing scenario summary ${preset.id}`);
      assert.ok(scenarioCopy.rationale.trim().length > 0, `${locale} missing scenario rationale ${preset.id}`);
      for (const vb of preset.validityBoundaries) {
        const text = (ns.validity.boundaries as Record<string, string>)[vb.code];
        assert.ok(text && text.trim().length > 0, `${locale} missing boundary copy for ${vb.code}`);
      }
      for (const fw of preset.failureWarnings) {
        const entry = (ns.validity.warnings as Record<string, { message: string; mitigation: string }>)[fw.code];
        assert.ok(entry?.message?.trim(), `${locale} missing warning message for ${fw.code}`);
        assert.ok(entry?.mitigation?.trim(), `${locale} missing warning mitigation for ${fw.code}`);
      }
    }
    const serialized = JSON.stringify(ns);
    assert.ok(!serialized.includes('脚印') && !serialized.includes('足迹'), `${locale} contains banned wording`);
  }
});
