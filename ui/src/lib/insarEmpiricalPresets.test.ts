import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  C_BAND_MAX_GRADIENT_CM_PER_PX,
  INSAR_STUDY_AREA_PRESETS_FALLBACK,
  L_BAND_MAX_GRADIENT_CM_PER_PX,
  evaluatePresetDrift,
  formatPresetOverrideLabel,
  getInsarStudyAreaPresetById,
  listInsarStudyAreaPresets,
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

test('TypeScript fallback stays in parity with Rust src-tauri/src/insar_presets.rs', () => {
  const rustSrc = fs.readFileSync(RUST_PRESETS_PATH, 'utf8');

  // Verify physics constants match Rust SSOT.
  assert.match(rustSrc, /C_BAND_MAX_GRADIENT_CM_PER_PX:\s*f64\s*=\s*1\.38;/);
  assert.match(rustSrc, /L_BAND_MAX_GRADIENT_CM_PER_PX:\s*f64\s*=\s*5\.96;/);

  // Verify all 6 enum variants and key labels/URLs exist in Rust SSOT.
  const expectedVariants = [
    'UrbanSubsidence',
    'AlpineVegetatedLandslide',
    'MiningLargeGradientCollapse',
    'VolcanicDeformation',
    'PermafrostSeasonalFreezeThaw',
    'EarthquakeCoPostseismic',
  ];
  for (const variant of expectedVariants) {
    assert.ok(
      rustSrc.includes(`InsarStudyAreaPresetId::${variant}`),
      `Rust SSOT missing variant ${variant}`,
    );
  }

  for (const preset of INSAR_STUDY_AREA_PRESETS_FALLBACK) {
    assert.ok(
      rustSrc.includes(preset.labelZh),
      `Rust SSOT missing labelZh for ${preset.id}: ${preset.labelZh}`,
    );
    assert.ok(
      rustSrc.includes(preset.labelEn),
      `Rust SSOT missing labelEn for ${preset.id}: ${preset.labelEn}`,
    );
    for (const citation of preset.citations) {
      assert.ok(
        rustSrc.includes(citation.url),
        `Rust SSOT missing citation URL for ${preset.id}: ${citation.url}`,
      );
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
