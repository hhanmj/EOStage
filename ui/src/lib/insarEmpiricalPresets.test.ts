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

test('TypeScript fallback stays in full per-preset parity with contracts/v3/insar-scenario-presets.v1.json embedded by Rust', () => {
  const rustSrc = fs.readFileSync(RUST_PRESETS_PATH, 'utf8');

  // Verify Rust SSOT embeds the v1 JSON contract and preserves physics constants.
  assert.match(
    rustSrc,
    /include_str!\(\s*"\.\.\/\.\.\/contracts\/v3\/insar-scenario-presets\.v1\.json"\s*\)/,
    'Rust insar_presets.rs must embed contracts/v3/insar-scenario-presets.v1.json via include_str!',
  );
  assert.match(rustSrc, /C_BAND_MAX_GRADIENT_CM_PER_PX:\s*f64\s*=\s*1\.38;/);
  assert.match(rustSrc, /L_BAND_MAX_GRADIENT_CM_PER_PX:\s*f64\s*=\s*5\.96;/);

  const contract = JSON.parse(fs.readFileSync(CONTRACT_PRESETS_PATH, 'utf8')) as {
    schemaVersion: string;
    physicalConstants: {
      cBandMaxGradientCmPerPx: number;
      lBandMaxGradientCmPerPx: number;
    };
    scenarios: Array<{
      id: InsarStudyAreaPresetId;
      labelZh: string;
      labelEn: string;
      labelJa: string;
      summary: string;
      recommendedSop: string;
      workflowMode: string;
      recommendedSensors: string[];
      typicalRegions: string[];
      physicsRationale: string;
      forbiddenConfigs: string[];
      citations: Array<{ label: string; url: string }>;
      mintpy: {
        tropoMethod: string;
        deramp: string;
        unwrapErrorMethod: string;
        unwrapConnCompMinArea: number;
        minTempCoh: number;
        ionosphericDelayMethod: string;
      };
      hyp3: {
        looks: string;
        applyWaterMask: boolean;
        phaseFilterParameter: number;
      };
      cBandAdaptation: {
        sensorExamples: string[];
        ionosphericDelayMethod: string;
        notes: string;
      };
      lBandAdaptation: {
        sensorExamples: string[];
        unwrapConnCompMinArea80m: number;
        ionosphericDelayMethod: string;
        notes: string;
      };
    }>;
  };

  assert.equal(contract.schemaVersion, '1.0.0');
  assert.equal(contract.physicalConstants.cBandMaxGradientCmPerPx, C_BAND_MAX_GRADIENT_CM_PER_PX);
  assert.equal(contract.physicalConstants.lBandMaxGradientCmPerPx, L_BAND_MAX_GRADIENT_CM_PER_PX);
  assert.equal(contract.scenarios.length, 6);
  assert.deepEqual(
    contract.scenarios.map((s) => s.id),
    EXPECTED_IDS,
  );

  const byId = new Map(contract.scenarios.map((s) => [s.id, s]));

  for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
    const spec = byId.get(preset.id);
    assert.ok(spec, `Missing JSON contract scenario for ${preset.id}`);

    assert.equal(spec.labelZh, preset.labelZh);
    assert.equal(spec.labelEn, preset.labelEn);
    assert.ok(spec.labelJa.length > 0, `Contract ${preset.id} must include labelJa`);
    assert.equal(spec.summary, preset.summary);
    assert.equal(spec.recommendedSop, preset.recommendedSop);
    assert.equal(spec.physicsRationale, preset.physicsRationale);
    assert.deepEqual(spec.recommendedSensors, preset.recommendedSensors);
    assert.deepEqual(spec.typicalRegions, preset.typicalRegions);
    assert.deepEqual(spec.cBandAdaptation.sensorExamples, preset.cBandAdaptation.sensorExamples);
    assert.deepEqual(spec.lBandAdaptation.sensorExamples, preset.lBandAdaptation.sensorExamples);
    assert.equal(spec.lBandAdaptation.notes, preset.lBandAdaptation.notes);

    // Every fallback forbidden config and citation must exist in the JSON SSOT.
    for (const forbidden of preset.forbiddenConfigs) {
      assert.ok(
        spec.forbiddenConfigs.includes(forbidden),
        `Contract ${preset.id} missing forbidden config: ${forbidden}`,
      );
    }
    for (const citation of preset.citations) {
      assert.equal(typeof citation.label, 'string');
      assert.ok(citation.label.length > 0);
      assert.ok(!('title' in citation));
      assert.ok(
        spec.citations.some((c) => c.label === citation.label && c.url === citation.url),
        `Contract ${preset.id} missing citation: ${citation.label} (${citation.url})`,
      );
    }

    assert.equal(spec.mintpy.tropoMethod, preset.mintpy.tropoMethod);
    assert.equal(spec.mintpy.deramp, preset.mintpy.deramp);
    assert.equal(spec.mintpy.unwrapErrorMethod, preset.mintpy.unwrapErrorMethod);
    assert.equal(spec.mintpy.unwrapConnCompMinArea, preset.mintpy.unwrapConnCompMinArea);
    assert.equal(spec.lBandAdaptation.unwrapConnCompMinArea80m, preset.lBandAdaptation.unwrapConnCompMinArea80m);
    assert.equal(spec.mintpy.minTempCoh, preset.mintpy.minTempCoh);
    assert.deepEqual(spec.hyp3, preset.hyp3);
    assert.equal(spec.lBandAdaptation.ionosphericDelayMethod, 'split_spectrum');

    if (preset.id === 'earthquake_co_postseismic') {
      // HyP3 C-band stacks lack ionStack.h5; JSON SSOT enforces 'no' for C-band HyP3.
      assert.equal(spec.mintpy.ionosphericDelayMethod, 'no');
      assert.equal(spec.cBandAdaptation.ionosphericDelayMethod, 'no');
      assert.ok(spec.cBandAdaptation.notes.startsWith(preset.cBandAdaptation.notes));
    } else {
      assert.equal(spec.mintpy.ionosphericDelayMethod, preset.mintpy.ionosphericDelayMethod);
      assert.equal(spec.cBandAdaptation.ionosphericDelayMethod, preset.cBandAdaptation.ionosphericDelayMethod);
      assert.equal(spec.cBandAdaptation.notes, preset.cBandAdaptation.notes);
    }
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

test('all 19 contract validityBoundaries match insarEmpiricalPresets.ts and all 3 locale limits (C/L bands)', () => {
  const contractPath = path.resolve(__dirname, '../../../contracts/v3/insar-scenario-presets.v1.json');
  const raw = JSON.parse(fs.readFileSync(contractPath, 'utf8'));
  const contractPresets: Array<{
    id: string;
    validityBoundaries: Array<{
      code: string;
      metric: string;
      cBandLimit: string;
      lBandLimit: string;
    }>;
  }> = Array.isArray(raw) ? raw : raw.presets ?? raw.scenarios ?? [];

  const extractThresholdTokens = (text: string): string[] => {
    const normalized = text
      .replace(/≤/g, '<=')
      .replace(/≥/g, '>=');
    const ops = Array.from(normalized.matchAll(/(<=|>=|<|>)\s*(\d+(?:\.\d+)?)/g)).map(
      (m) => `${m[1]}${m[2]}`,
    );
    const allNums = Array.from(normalized.matchAll(/\d+(?:\.\d+)?/g)).map((m) => m[0]);
    const opNums = new Set(ops.map((o) => o.replace(/^(<=|>=|<|>)/, '')));
    const bareNums = allNums.filter((n) => !opNums.has(n));
    return [...ops, ...bareNums].sort();
  };

  let boundaryCount = 0;
  let fallbackBoundaryCount = 0;
  for (const cp of contractPresets) {
    const fbPreset = INSAR_STUDY_AREA_PRESETS_FALLBACK.find((p) => p.id === cp.id);
    assert.ok(fbPreset, `missing fallback preset ${cp.id}`);
    assert.deepEqual(
      fbPreset.validityBoundaries.map((v) => v.code).sort(),
      cp.validityBoundaries.map((v) => v.code).sort(),
      `fallback boundary code set mismatch for preset ${cp.id}`,
    );
    fallbackBoundaryCount += fbPreset.validityBoundaries.length;

    for (const cvb of cp.validityBoundaries) {
      boundaryCount += 1;
      const enLimits = (MESSAGES.en.insarPresets.validity.limits as Record<string, { c: string; l: string }>)[cvb.code];
      assert.ok(enLimits, `en missing limits for ${cvb.code}`);
      assert.equal(enLimits.c, cvb.cBandLimit, `en C-band mismatch for ${cvb.code}`);
      assert.equal(enLimits.l, cvb.lBandLimit, `en L-band mismatch for ${cvb.code}`);

      // Fallback TS copy must match contract with zero skips (code, metric, C/L limits).
      const fbVb = fbPreset.validityBoundaries.find((v) => v.code === cvb.code);
      assert.ok(fbVb, `fallback missing boundary ${cvb.code} in ${cp.id}`);
      assert.equal(fbVb.metric, cvb.metric, `fallback metric mismatch for ${cvb.code}`);
      assert.equal(fbVb.cBandLimit, cvb.cBandLimit, `fallback C-band mismatch for ${cvb.code}`);
      assert.equal(fbVb.lBandLimit, cvb.lBandLimit, `fallback L-band mismatch for ${cvb.code}`);

      // Every locale's operator + numeric thresholds for C and L bands must match the contract.
      const cTokens = extractThresholdTokens(cvb.cBandLimit);
      const lTokens = extractThresholdTokens(cvb.lBandLimit);
      for (const locale of ['zh-CN', 'en', 'ja'] as const) {
        const locLimits = (MESSAGES[locale].insarPresets.validity.limits as Record<string, { c: string; l: string }>)[cvb.code];
        assert.ok(locLimits, `${locale} missing limits for ${cvb.code}`);
        assert.deepEqual(extractThresholdTokens(locLimits.c), cTokens, `${locale} C-band operator/threshold mismatch for ${cvb.code}`);
        assert.deepEqual(extractThresholdTokens(locLimits.l), lTokens, `${locale} L-band operator/threshold mismatch for ${cvb.code}`);
      }
    }
  }
  assert.equal(boundaryCount, 19);
  assert.equal(fallbackBoundaryCount, 19);
});
