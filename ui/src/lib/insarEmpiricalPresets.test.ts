import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  C_BAND_MAX_GRADIENT_CM_PER_PX,
  INSAR_STUDY_AREA_PRESETS_FALLBACK,
  L_BAND_MAX_GRADIENT_CM_PER_PX,
  evaluateInsarPresetRedlines,
  evaluatePresetDrift,
  formatPresetOverrideLabel,
  getInsarStudyAreaPresetById,
  isValidStepFuncDateInput,
  listInsarStudyAreaPresets,
  normalizeStepFuncDateForMintpy,
  type InsarStudyAreaPresetId,
} from './insarEmpiricalPresets.ts';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const RUST_PRESETS_PATH = path.resolve(
  __dirname,
  '../../../src-tauri/src/insar_presets.rs',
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

test('TypeScript fallback stays in per-preset verbatim parity with Rust src-tauri/src/insar_presets.rs', () => {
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
