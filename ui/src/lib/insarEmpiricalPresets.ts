export type InsarStudyAreaPresetId =
  | 'urban_subsidence'
  | 'alpine_vegetated_landslide'
  | 'mining_large_gradient_collapse'
  | 'volcanic_deformation'
  | 'permafrost_seasonal_freeze_thaw'
  | 'earthquake_co_postseismic';

export interface InsarPresetCitation {
  label: string;
  url: string;
}

export interface InsarPresetMintPyParams {
  networkCoherenceBased: boolean;
  networkMinCoherence: number;
  networkKeepMinSpanTree: boolean;
  networkTempBaseMax: number | null;
  networkPerpBaseMax: number;
  networkConnNumMax: number | null;
  referenceMinCoherence: number;
  unwrapErrorMethod: string;
  unwrapConnCompMinArea: number;
  unwrapErrorBridgePtsRadius: number;
  unwrapErrorRamp: string;
  inversionWeightFunc: string;
  inversionMaskDataset: string;
  inversionMaskThreshold: number;
  minTempCoh: number;
  shadowMask: boolean;
  solidEarthTides: boolean;
  ionosphericDelayMethod: string;
  tropoMethod: string;
  deramp: string;
  topographicResidual: boolean;
  topographicResidualPolyOrder: number;
  residualRmsCutoff: number;
  timeFuncPolynomial: number;
  timeFuncPeriodic: string | null;
  promptStepFuncDate: boolean;
  promptTimeFuncLog: boolean;
}

export interface InsarPresetHyp3Params {
  looks: string;
  applyWaterMask: boolean;
  phaseFilterParameter: number;
}

export interface InsarPresetBandAdaptation {
  band: string;
  sensorExamples: string[];
  wavelengthM: number;
  maxPhaseGradientCmPerPx: number;
  networkTempBaseMaxDays: number | null;
  networkPerpBaseMaxM: number;
  unwrapConnCompMinArea40m: number;
  unwrapConnCompMinArea80m: number;
  unwrapErrorRamp: string;
  minTempCoh: number;
  ionosphericDelayMethod: string;
  notes: string;
}

export interface InsarEmpiricalPresetSpec {
  id: InsarStudyAreaPresetId;
  labelZh: string;
  labelEn: string;
  summary: string;
  recommendedSop: string;
  recommendedSensors: string[];
  typicalRegions: string[];
  mintpy: InsarPresetMintPyParams;
  hyp3: InsarPresetHyp3Params;
  cBandAdaptation: InsarPresetBandAdaptation;
  lBandAdaptation: InsarPresetBandAdaptation;
  forbiddenConfigs: string[];
  physicsRationale: string;
  citations: InsarPresetCitation[];
}

export const C_BAND_WAVELENGTH_M = 0.05546576;
export const L_BAND_WAVELENGTH_M = 0.2384035;
export const C_BAND_MAX_GRADIENT_CM_PER_PX = 1.38;
export const L_BAND_MAX_GRADIENT_CM_PER_PX = 5.96;

export const INSAR_STUDY_AREA_PRESETS_FALLBACK: readonly InsarEmpiricalPresetSpec[] = [
  {
    id: 'urban_subsidence',
    labelZh: '城市/平原地面沉降',
    labelEn: 'Urban & Alluvial Plain Subsidence',
    summary:
      'High-coherence urban infrastructure and alluvial plains (groundwater extraction, consolidation, seasonal aquifer rebound).',
    recommendedSop: 'sop_03_hyp3_mintpy_sbas',
    recommendedSensors: ['Sentinel-1 (C-band)', 'NISAR (L-band)'],
    typicalRegions: ['San Francisco Bay Area', 'North China Plain', 'Mexico City', 'Jakarta'],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.65,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 72,
      networkPerpBaseMax: 200,
      networkConnNumMax: null,
      referenceMinCoherence: 0.85,
      unwrapErrorMethod: 'bridging+phase_closure',
      unwrapConnCompMinArea: 2500,
      unwrapErrorBridgePtsRadius: 50,
      unwrapErrorRamp: 'no',
      inversionWeightFunc: 'var',
      inversionMaskDataset: 'no',
      inversionMaskThreshold: 0.4,
      minTempCoh: 0.7,
      shadowMask: false,
      solidEarthTides: false,
      ionosphericDelayMethod: 'no',
      tropoMethod: 'pyaps',
      deramp: 'linear',
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3,
      timeFuncPolynomial: 1,
      timeFuncPeriodic: '1.0',
      promptStepFuncDate: false,
      promptTimeFuncLog: false,
    },
    hyp3: {
      looks: '10x2',
      applyWaterMask: true,
      phaseFilterParameter: 0.5,
    },
    cBandAdaptation: {
      band: 'C-band',
      sensorExamples: ['Sentinel-1A/C'],
      wavelengthM: C_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: C_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 72,
      networkPerpBaseMaxM: 200,
      unwrapConnCompMinArea40m: 2500,
      unwrapConnCompMinArea80m: 400,
      unwrapErrorRamp: 'no',
      minTempCoh: 0.7,
      ionosphericDelayMethod: 'no',
      notes: 'Standard MintPy SanFranSenDT42 baseline for high-coherence urban corridors.',
    },
    lBandAdaptation: {
      band: 'L-band',
      sensorExamples: ['NISAR', 'ALOS-2'],
      wavelengthM: L_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: L_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 120,
      networkPerpBaseMaxM: 600,
      unwrapConnCompMinArea40m: 2500,
      unwrapConnCompMinArea80m: 400,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.7,
      ionosphericDelayMethod: 'split_spectrum',
      notes:
        'Scale unwrapConnCompMinArea to 400 px for 80 m NISAR GUNW; enable linear ramp and split-spectrum ionospheric correction.',
    },
    forbiddenConfigs: [
      'tropoMethod=height_correlation (flat alluvial plains have low elevation relief, causing false correlation with subsidence bowls)',
    ],
    physicsRationale:
      'Flat plains lack topographic relief for empirical phase-elevation regression; ERA5 (pyaps) removes stratified delay without absorbing subsidence bowls, while annual periodic terms separate seasonal groundwater rebound from secular subsidence.',
    citations: [
      {
        label: 'MintPy SanFranSenDT42.txt',
        url: 'https://github.com/insarlab/MintPy/blob/main/docs/templates/SanFranSenDT42.txt',
      },
      {
        label: 'EarthScope 2026 NISAR MintPy Notebook',
        url: 'https://github.com/isceplus/2026-earthscope_isceplus_course/blob/main/4.4_Intro_to_MintPy/smallbaselineApp_nisar.ipynb',
      },
    ],
  },
  {
    id: 'alpine_vegetated_landslide',
    labelZh: '高山峡谷/植被滑坡',
    labelEn: 'Alpine Canyon & Vegetated Landslide',
    summary:
      'Steep mountain canyons and vegetated slopes with severe temporal decorrelation, layover/shadow, and strong stratified tropospheric delay.',
    recommendedSop: 'sop_03_hyp3_mintpy_sbas',
    recommendedSensors: ['NISAR (L-band)', 'ALOS-2 (L-band)', 'Sentinel-1 (C-band)'],
    typicalRegions: ['Jinsha River Canyon', 'Bailong River', 'Big Sur', 'Swiss Alps'],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.45,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 36,
      networkPerpBaseMax: 150,
      networkConnNumMax: null,
      referenceMinCoherence: 0.8,
      unwrapErrorMethod: 'bridging+phase_closure',
      unwrapConnCompMinArea: 500,
      unwrapErrorBridgePtsRadius: 15,
      unwrapErrorRamp: 'linear',
      inversionWeightFunc: 'var',
      inversionMaskDataset: 'coherence',
      inversionMaskThreshold: 0.3,
      minTempCoh: 0.5,
      shadowMask: true,
      solidEarthTides: false,
      ionosphericDelayMethod: 'no',
      tropoMethod: 'gacos',
      deramp: 'linear',
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3,
      timeFuncPolynomial: 2,
      timeFuncPeriodic: null,
      promptStepFuncDate: false,
      promptTimeFuncLog: false,
    },
    hyp3: {
      looks: '5x1',
      applyWaterMask: true,
      phaseFilterParameter: 0.65,
    },
    cBandAdaptation: {
      band: 'C-band',
      sensorExamples: ['Sentinel-1A/C'],
      wavelengthM: C_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: C_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 36,
      networkPerpBaseMaxM: 150,
      unwrapConnCompMinArea40m: 500,
      unwrapConnCompMinArea80m: 150,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.5,
      ionosphericDelayMethod: 'no',
      notes: 'Short temporal baselines (<=36 days) and higher spatial resolution (5x1) preserve small slope bodies.',
    },
    lBandAdaptation: {
      band: 'L-band',
      sensorExamples: ['NISAR', 'ALOS-2'],
      wavelengthM: L_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: L_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 96,
      networkPerpBaseMaxM: 500,
      unwrapConnCompMinArea40m: 500,
      unwrapConnCompMinArea80m: 150,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.6,
      ionosphericDelayMethod: 'split_spectrum',
      notes: 'L-band penetrates forest canopy and maintains coherence over longer baselines; scale minArea to 150 px on 80 m GUNW.',
    },
    forbiddenConfigs: [
      'shadowMask=false (unmasked layover/shadow pixels corrupt slope velocity inversion)',
      'minTempCoh>=0.7 on vegetated C-band slopes (over-masks the active landslide body)',
    ],
    physicsRationale:
      'Steep alpine terrain introduces layover/shadow artifacts and strong elevation-dependent tropospheric delay; short baselines, smaller connected-component area thresholds, shadow masking, and GACOS/ERA5 tropospheric correction preserve localized slope kinematics while quadratic polynomials capture pre-failure acceleration.',
    citations: [
      {
        label: 'MintPy KirishimaAlos2DT23F2970.template',
        url: 'https://github.com/insarlab/MintPy/blob/main/docs/templates/KirishimaAlos2DT23F2970.template',
      },
      {
        label: 'COMET LiCSBAS15_mask_ts.py',
        url: 'https://github.com/comet-licsar/LiCSBAS/blob/main/bin/LiCSBAS15_mask_ts.py',
      },
    ],
  },
  {
    id: 'mining_large_gradient_collapse',
    labelZh: '矿区大梯度塌陷',
    labelEn: 'Mining Large-Gradient Subsidence & Collapse',
    summary:
      'Active underground or open-pit mining zones with extreme localized displacement gradients approaching or exceeding phase-unwrapping aliasing limits.',
    recommendedSop: 'sop_02_local_sbas',
    recommendedSensors: ['NISAR (L-band)', 'ALOS-2 (L-band)', 'Sentinel-1 (C-band, short baseline / POT)'],
    typicalRegions: ['Datong Coal Basin', 'Ordos Mining Belt', 'Ruhr Coalfield', 'Atacama Open Pits'],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.4,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 24,
      networkPerpBaseMax: 150,
      networkConnNumMax: 2,
      referenceMinCoherence: 0.8,
      unwrapErrorMethod: 'bridging',
      unwrapConnCompMinArea: 400,
      unwrapErrorBridgePtsRadius: 15,
      unwrapErrorRamp: 'linear',
      inversionWeightFunc: 'coh',
      inversionMaskDataset: 'coherence',
      inversionMaskThreshold: 0.25,
      minTempCoh: 0.45,
      shadowMask: false,
      solidEarthTides: false,
      ionosphericDelayMethod: 'no',
      tropoMethod: 'pyaps',
      deramp: 'linear',
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 4,
      timeFuncPolynomial: 2,
      timeFuncPeriodic: null,
      promptStepFuncDate: false,
      promptTimeFuncLog: false,
    },
    hyp3: {
      looks: '5x1',
      applyWaterMask: true,
      phaseFilterParameter: 0.3,
    },
    cBandAdaptation: {
      band: 'C-band',
      sensorExamples: ['Sentinel-1A/C'],
      wavelengthM: C_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: C_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 24,
      networkPerpBaseMaxM: 150,
      unwrapConnCompMinArea40m: 400,
      unwrapConnCompMinArea80m: 150,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.45,
      ionosphericDelayMethod: 'no',
      notes: 'C-band phase aliases above 1.38 cm/pixel; switch to Pixel Offset Tracking (POT) when collapse gradient exceeds this ceiling.',
    },
    lBandAdaptation: {
      band: 'L-band',
      sensorExamples: ['NISAR', 'ALOS-2'],
      wavelengthM: L_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: L_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 48,
      networkPerpBaseMaxM: 500,
      unwrapConnCompMinArea40m: 400,
      unwrapConnCompMinArea80m: 150,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.45,
      ionosphericDelayMethod: 'split_spectrum',
      notes: 'L-band extends phase-gradient tolerance to 5.96 cm/pixel; switch to POT above 5.96 cm/pixel.',
    },
    forbiddenConfigs: [
      'C-band phase unwrapping when displacement gradient exceeds 1.38 cm/pixel (aliasing requires Pixel Offset Tracking)',
      'L-band phase unwrapping when displacement gradient exceeds 5.96 cm/pixel (aliasing requires Pixel Offset Tracking)',
      'aggressive Goldstein phaseFilterParameter >= 0.7 (smears high-frequency mining collapse fringes)',
    ],
    physicsRationale:
      'High-gradient mining bowls violate the Nyquist half-fringe-per-pixel unwrapping limit (lambda/4 = 1.38 cm/px in C-band, 5.96 cm/px in L-band). Minimal temporal baselines, light filtering (0.3), coherence weighting, and early POT fallback prevent severe underestimation of collapse centers.',
    citations: [
      {
        label: 'MintPy Discussion #1033 (High-Gradient Unwrapping)',
        url: 'https://github.com/insarlab/MintPy/discussions/1033',
      },
      {
        label: 'COMET LiCSBAS15_mask_ts.py',
        url: 'https://github.com/comet-licsar/LiCSBAS/blob/main/bin/LiCSBAS15_mask_ts.py',
      },
    ],
  },
  {
    id: 'volcanic_deformation',
    labelZh: '火山充排形变与喷发',
    labelEn: 'Volcanic Inflation, Deflation & Eruption',
    summary:
      'Volcanic edifices where magma chamber inflation/deflation correlates strongly with summit elevation and eruption step offsets occur.',
    recommendedSop: 'sop_03_hyp3_mintpy_sbas',
    recommendedSensors: ['Sentinel-1 (C-band)', 'NISAR (L-band)', 'ALOS-2 (L-band)'],
    typicalRegions: ['Fernandina', 'Kilauea', 'Etna', 'Changbaishan', 'Reykjanes'],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.6,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 60,
      networkPerpBaseMax: 200,
      networkConnNumMax: null,
      referenceMinCoherence: 0.85,
      unwrapErrorMethod: 'bridging+phase_closure',
      unwrapConnCompMinArea: 1000,
      unwrapErrorBridgePtsRadius: 50,
      unwrapErrorRamp: 'linear',
      inversionWeightFunc: 'var',
      inversionMaskDataset: 'no',
      inversionMaskThreshold: 0.4,
      minTempCoh: 0.65,
      shadowMask: true,
      solidEarthTides: false,
      ionosphericDelayMethod: 'no',
      tropoMethod: 'pyaps',
      deramp: 'linear',
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3,
      timeFuncPolynomial: 1,
      timeFuncPeriodic: null,
      promptStepFuncDate: true,
      promptTimeFuncLog: false,
    },
    hyp3: {
      looks: '10x2',
      applyWaterMask: true,
      phaseFilterParameter: 0.55,
    },
    cBandAdaptation: {
      band: 'C-band',
      sensorExamples: ['Sentinel-1A/C'],
      wavelengthM: C_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: C_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 60,
      networkPerpBaseMaxM: 200,
      unwrapConnCompMinArea40m: 1000,
      unwrapConnCompMinArea80m: 250,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.65,
      ionosphericDelayMethod: 'no',
      notes: 'Matches MintPy FernandinaSenDT128 workflow; prompt for eruption stepFuncDate.',
    },
    lBandAdaptation: {
      band: 'L-band',
      sensorExamples: ['NISAR', 'ALOS-2'],
      wavelengthM: L_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: L_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 120,
      networkPerpBaseMaxM: 600,
      unwrapConnCompMinArea40m: 1000,
      unwrapConnCompMinArea80m: 250,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.65,
      ionosphericDelayMethod: 'split_spectrum',
      notes: 'Matches Galapagos ALOS L-band volcano monitoring; scale minArea to 250 px for 80 m GUNW.',
    },
    forbiddenConfigs: [
      'tropoMethod=height_correlation (volcanic edifice inflation/deflation is radially concentric with elevation and gets erased by empirical phase-height regression)',
    ],
    physicsRationale:
      'Magma-driven inflation/deflation on conical volcanic edifices is spatially correlated with topography; empirical height_correlation absorbs the true volcanic signal, so numerical weather model correction (pyaps/ERA5) plus explicit eruption stepFuncDate modeling is mandatory.',
    citations: [
      {
        label: 'MintPy FernandinaSenDT128.txt',
        url: 'https://github.com/insarlab/MintPy/blob/main/docs/templates/FernandinaSenDT128.txt',
      },
      {
        label: 'MintPy GalapagosAlosAT133.template',
        url: 'https://github.com/insarlab/MintPy/blob/main/docs/templates/GalapagosAlosAT133.template',
      },
    ],
  },
  {
    id: 'permafrost_seasonal_freeze_thaw',
    labelZh: '高寒冻土季节冻融',
    labelEn: 'Alpine & Arctic Permafrost Freeze-Thaw',
    summary:
      'Active-layer freeze-thaw heave/subsidence with strong seasonal soil-moisture fading-signal phase closure bias and long-wavelength regional signals.',
    recommendedSop: 'sop_03_hyp3_mintpy_sbas',
    recommendedSensors: ['NISAR (L-band)', 'Sentinel-1 (C-band)'],
    typicalRegions: ['Qinghai-Tibet Plateau', 'North Slope of Alaska', 'Siberian Permafrost'],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.45,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: null,
      networkPerpBaseMax: 150,
      networkConnNumMax: null,
      referenceMinCoherence: 0.85,
      unwrapErrorMethod: 'bridging+phase_closure',
      unwrapConnCompMinArea: 1000,
      unwrapErrorBridgePtsRadius: 50,
      unwrapErrorRamp: 'linear',
      inversionWeightFunc: 'var',
      inversionMaskDataset: 'coherence',
      inversionMaskThreshold: 0.3,
      minTempCoh: 0.45,
      shadowMask: true,
      solidEarthTides: true,
      ionosphericDelayMethod: 'no',
      tropoMethod: 'pyaps',
      deramp: 'no',
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3,
      timeFuncPolynomial: 1,
      timeFuncPeriodic: '1.0,0.5',
      promptStepFuncDate: false,
      promptTimeFuncLog: false,
    },
    hyp3: {
      looks: '10x2',
      applyWaterMask: true,
      phaseFilterParameter: 0.65,
    },
    cBandAdaptation: {
      band: 'C-band',
      sensorExamples: ['Sentinel-1A/C'],
      wavelengthM: C_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: C_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: null,
      networkPerpBaseMaxM: 150,
      unwrapConnCompMinArea40m: 1000,
      unwrapConnCompMinArea80m: 250,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.45,
      ionosphericDelayMethod: 'no',
      notes: 'Keep annual winter-to-winter links (no tight tempBaseMax cap) and monitor phase-closure fading-signal bias.',
    },
    lBandAdaptation: {
      band: 'L-band',
      sensorExamples: ['NISAR', 'ALOS-2'],
      wavelengthM: L_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: L_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: null,
      networkPerpBaseMaxM: 500,
      unwrapConnCompMinArea40m: 1000,
      unwrapConnCompMinArea80m: 250,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.55,
      ionosphericDelayMethod: 'split_spectrum',
      notes: 'L-band reduces snow/soil-moisture decorrelation; scale minArea to 250 px on 80 m GUNW.',
    },
    forbiddenConfigs: [
      'deramp=linear or quadratic (removes broad regional freeze-thaw and plateau-scale deformation)',
      'ignoring avg_phase_bias_rad > 1.0 rad (soil moisture fading-signal loop closure bias creates fake secular subsidence)',
    ],
    physicsRationale:
      'Permafrost active-layer cycles span wide basins and exhibit seasonal snow/moisture decorrelation plus loop-closure fading-signal bias; disabling deramp, enabling solid Earth tides, preserving multi-season coherence links, and fitting annual + semi-annual harmonics (1.0, 0.5 yr) isolate true thaw settlement.',
    citations: [
      {
        label: 'ASF OpenSARlab S1_Seasonal_SBAS.ipynb',
        url: 'https://github.com/ASFOpenSARlab/opensarlab_MintPy_Recipe_Book/blob/main/S1_Seasonal_SBAS.ipynb',
      },
      {
        label: 'COMET LiCSBAS15_mask_ts.py',
        url: 'https://github.com/comet-licsar/LiCSBAS/blob/main/bin/LiCSBAS15_mask_ts.py',
      },
    ],
  },
  {
    id: 'earthquake_co_postseismic',
    labelZh: '地震同震与震后形变',
    labelEn: 'Coseismic & Postseismic Deformation',
    summary:
      'Long-wavelength tectonic coseismic step offsets and logarithmic postseismic afterslip/viscoelastic relaxation across wide swaths.',
    recommendedSop: 'sop_03_hyp3_mintpy_sbas',
    recommendedSensors: ['NISAR (L-band)', 'Sentinel-1 (C-band)'],
    typicalRegions: ['Ridgecrest', 'Dingri / Tibetan Plateau', 'Kahramanmaras', 'Kumamoto'],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.6,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 60,
      networkPerpBaseMax: 200,
      networkConnNumMax: null,
      referenceMinCoherence: 0.85,
      unwrapErrorMethod: 'bridging',
      unwrapConnCompMinArea: 2500,
      unwrapErrorBridgePtsRadius: 50,
      unwrapErrorRamp: 'linear',
      inversionWeightFunc: 'var',
      inversionMaskDataset: 'no',
      inversionMaskThreshold: 0.4,
      minTempCoh: 0.65,
      shadowMask: true,
      solidEarthTides: true,
      ionosphericDelayMethod: 'split_spectrum',
      tropoMethod: 'pyaps',
      deramp: 'no',
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3,
      timeFuncPolynomial: 1,
      timeFuncPeriodic: null,
      promptStepFuncDate: true,
      promptTimeFuncLog: true,
    },
    hyp3: {
      looks: '20x4',
      applyWaterMask: true,
      phaseFilterParameter: 0.45,
    },
    cBandAdaptation: {
      band: 'C-band',
      sensorExamples: ['Sentinel-1A/C'],
      wavelengthM: C_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: C_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 60,
      networkPerpBaseMaxM: 200,
      unwrapConnCompMinArea40m: 2500,
      unwrapConnCompMinArea80m: 400,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.65,
      ionosphericDelayMethod: 'split_spectrum',
      notes: 'Matches MintPy RidgecrestSenDT71; disable deramp and prompt for mainshock stepFuncDate and postseismic logFunc.',
    },
    lBandAdaptation: {
      band: 'L-band',
      sensorExamples: ['NISAR', 'ALOS-2'],
      wavelengthM: L_BAND_WAVELENGTH_M,
      maxPhaseGradientCmPerPx: L_BAND_MAX_GRADIENT_CM_PER_PX,
      networkTempBaseMaxDays: 120,
      networkPerpBaseMaxM: 600,
      unwrapConnCompMinArea40m: 2500,
      unwrapConnCompMinArea80m: 400,
      unwrapErrorRamp: 'linear',
      minTempCoh: 0.65,
      ionosphericDelayMethod: 'split_spectrum',
      notes: 'L-band preserves near-fault coherence across meter-scale ruptures; scale minArea to 400 px for 80 m GUNW.',
    },
    forbiddenConfigs: [
      'deramp=linear or quadratic (erases true long-wavelength coseismic and postseismic tectonic deformation field)',
    ],
    physicsRationale:
      'Tectonic coseismic and postseismic fields span tens to hundreds of kilometers; spatial deramping removes genuine fault-slip signal. Solid Earth tides, split-spectrum ionospheric correction, ERA5 tropospheric correction, and explicit step + logarithmic postseismic time functions preserve tectonic fidelity.',
    citations: [
      {
        label: 'MintPy RidgecrestSenDT71.txt',
        url: 'https://github.com/insarlab/MintPy/blob/main/docs/templates/RidgecrestSenDT71.txt',
      },
      {
        label: 'EarthScope 2026 ARIA Error Analysis Notebook',
        url: 'https://github.com/isceplus/2026-earthscope_isceplus_course/blob/main/5.1_TSAnalysis_with_MintPy_ErrorAnalysis/smallbaselineApp_aria.ipynb',
      },
    ],
  },
];

export type TauriInvokeFn = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

function cloneFallbackPresets(): InsarEmpiricalPresetSpec[] {
  return INSAR_STUDY_AREA_PRESETS_FALLBACK.map((preset) => ({
    ...preset,
    recommendedSensors: [...preset.recommendedSensors],
    typicalRegions: [...preset.typicalRegions],
    mintpy: { ...preset.mintpy },
    hyp3: { ...preset.hyp3 },
    cBandAdaptation: {
      ...preset.cBandAdaptation,
      sensorExamples: [...preset.cBandAdaptation.sensorExamples],
    },
    lBandAdaptation: {
      ...preset.lBandAdaptation,
      sensorExamples: [...preset.lBandAdaptation.sensorExamples],
    },
    forbiddenConfigs: [...preset.forbiddenConfigs],
    citations: preset.citations.map((c) => ({ ...c })),
  }));
}

export async function listInsarStudyAreaPresets(
  invokeOverride?: TauriInvokeFn,
): Promise<InsarEmpiricalPresetSpec[]> {
  try {
    let invokeFn = invokeOverride;
    if (!invokeFn) {
      const mod = await import('@tauri-apps/api/core');
      invokeFn = mod.invoke as TauriInvokeFn;
    }
    const presets = await invokeFn<InsarEmpiricalPresetSpec[]>('list_insar_study_area_presets');
    if (Array.isArray(presets) && presets.length > 0) {
      return presets;
    }
  } catch {
    // Non-Tauri browser/test environment or IPC error: fall back to static SSOT mirror.
  }
  return cloneFallbackPresets();
}

export function getInsarStudyAreaPresetById(
  id: InsarStudyAreaPresetId,
  presets: readonly InsarEmpiricalPresetSpec[] = INSAR_STUDY_AREA_PRESETS_FALLBACK,
): InsarEmpiricalPresetSpec | undefined {
  return presets.find((p) => p.id === id);
}

export interface PresetDriftResult {
  presetId: InsarStudyAreaPresetId;
  hasOverrides: boolean;
  overriddenKeys: string[];
}

export function evaluatePresetDrift(
  preset: InsarEmpiricalPresetSpec,
  currentMintPy: Partial<InsarPresetMintPyParams>,
): PresetDriftResult {
  const overriddenKeys: string[] = [];
  const base = preset.mintpy;
  for (const key of Object.keys(currentMintPy) as Array<keyof InsarPresetMintPyParams>) {
    const candidate = currentMintPy[key];
    if (candidate === undefined) {
      continue;
    }
    if (candidate !== base[key]) {
      overriddenKeys.push(key);
    }
  }
  return {
    presetId: preset.id,
    hasOverrides: overriddenKeys.length > 0,
    overriddenKeys,
  };
}

export function formatPresetOverrideLabel(
  preset: InsarEmpiricalPresetSpec,
  drift: PresetDriftResult,
  locale: 'zh' | 'en' = 'zh',
): string {
  const baseLabel = locale === 'zh' ? preset.labelZh : preset.labelEn;
  if (!drift.hasOverrides) {
    return baseLabel;
  }
  const count = drift.overriddenKeys.length;
  return locale === 'zh'
    ? `${baseLabel} (已自定义 ${count} 项)`
    : `${baseLabel} (Custom: ${count} override${count === 1 ? '' : 's'})`;
}
