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
    id: "urban_subsidence",
    labelZh: "城市/平原地面沉降",
    labelEn: "Urban & Alluvial Plain Subsidence",
    summary: "High-coherence urban basins and alluvial plains with groundwater-driven subsidence and seasonal aquifer rebound.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    recommendedSensors: [
      "Sentinel-1 IW VV",
      "NISAR L-band GUNW (suburban/farmland)"
    ],
    typicalRegions: [
      "Mexico City",
      "Beijing Plain",
      "San Francisco Bay",
      "Houston"
    ],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.65,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 72.0,
      networkPerpBaseMax: 200.0,
      networkConnNumMax: null,
      referenceMinCoherence: 0.85,
      unwrapErrorMethod: "bridging+phase_closure",
      unwrapConnCompMinArea: 2500.0,
      unwrapErrorBridgePtsRadius: 50,
      unwrapErrorRamp: "no",
      inversionWeightFunc: "var",
      inversionMaskDataset: "no",
      inversionMaskThreshold: 0.4,
      minTempCoh: 0.7,
      shadowMask: false,
      solidEarthTides: false,
      ionosphericDelayMethod: "no",
      tropoMethod: "pyaps",
      deramp: "linear",
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3.0,
      timeFuncPolynomial: 1,
      timeFuncPeriodic: "1.0",
      promptStepFuncDate: false,
      promptTimeFuncLog: false
    },
    hyp3: {
      looks: "10x2",
      applyWaterMask: true,
      phaseFilterParameter: 0.5
    },
    cBandAdaptation: {
      band: "C-band",
      sensorExamples: [
        "Sentinel-1 IW VV"
      ],
      wavelengthM: 0.05546576,
      maxPhaseGradientCmPerPx: 1.38,
      networkTempBaseMaxDays: 72.0,
      networkPerpBaseMaxM: 200.0,
      unwrapConnCompMinArea40m: 2500.0,
      unwrapConnCompMinArea80m: 400.0,
      unwrapErrorRamp: "no",
      minTempCoh: 0.7,
      ionosphericDelayMethod: "no",
      notes: "High urban coherence supports strict minTempCoh=0.70 and linear deramp with PyAPS ERA5 troposphere correction."
    },
    lBandAdaptation: {
      band: "L-band",
      sensorExamples: [
        "NISAR L-band GUNW"
      ],
      wavelengthM: 0.2384035,
      maxPhaseGradientCmPerPx: 5.96,
      networkTempBaseMaxDays: 120.0,
      networkPerpBaseMaxM: 600.0,
      unwrapConnCompMinArea40m: 2500.0,
      unwrapConnCompMinArea80m: 400.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.7,
      ionosphericDelayMethod: "split_spectrum",
      notes: "L-band improves coherence in vegetated suburbs/farmland; enable split_spectrum ionosphere removal, unwrap_error_ramp=linear, and scale connCompMinArea down to 400 px for 80 m GUNW."
    },
    forbiddenConfigs: [
      "tropo_method = height_correlation (flat basins lack elevation dynamic range and alias basin subsidence into DEM regression)"
    ],
    physicsRationale: "Flat urban basins have minimal elevation relief; empirical phase-elevation regression (height_correlation) is ill-conditioned and risks removing true subsidence. Use ERA5/PyAPS weather models and include an annual periodic term (1.0 yr) to separate seasonal groundwater oscillation from secular compaction.",
    citations: [
      {
        label: "MintPy SanFranSenDT42 Template",
        url: "https://github.com/insarlab/MintPy/blob/main/docs/templates/SanFranSenDT42.txt"
      },
      {
        label: "EarthScope 2026 MintPy ARIA Error Analysis",
        url: "https://github.com/isceplus/2026-earthscope_isceplus_course/blob/main/5.1_TSAnalysis_with_MintPy_ErrorAnalysis/smallbaselineApp_aria.ipynb"
      }
    ]
  },
  {
    id: "alpine_vegetated_landslide",
    labelZh: "高山峡谷/植被滑坡",
    labelEn: "Alpine Canyon & Vegetated Landslide",
    summary: "Steep vegetated canyons with strong topographic stratification, radar layover/shadow, and localized slope creep.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    recommendedSensors: [
      "NISAR L-band GSLC/GUNW",
      "Sentinel-1 IW Asc+Desc"
    ],
    typicalRegions: [
      "Jinsha River (Baige/Baihetan)",
      "Three Gorges Reservoir",
      "Big Sur California"
    ],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.45,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 36.0,
      networkPerpBaseMax: 150.0,
      networkConnNumMax: null,
      referenceMinCoherence: 0.8,
      unwrapErrorMethod: "bridging+phase_closure",
      unwrapConnCompMinArea: 500.0,
      unwrapErrorBridgePtsRadius: 15,
      unwrapErrorRamp: "linear",
      inversionWeightFunc: "var",
      inversionMaskDataset: "coherence",
      inversionMaskThreshold: 0.3,
      minTempCoh: 0.5,
      shadowMask: true,
      solidEarthTides: false,
      ionosphericDelayMethod: "no",
      tropoMethod: "gacos",
      deramp: "linear",
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3.0,
      timeFuncPolynomial: 2,
      timeFuncPeriodic: null,
      promptStepFuncDate: false,
      promptTimeFuncLog: false
    },
    hyp3: {
      looks: "5x1",
      applyWaterMask: true,
      phaseFilterParameter: 0.65
    },
    cBandAdaptation: {
      band: "C-band",
      sensorExamples: [
        "Sentinel-1 IW Asc+Desc"
      ],
      wavelengthM: 0.05546576,
      maxPhaseGradientCmPerPx: 1.38,
      networkTempBaseMaxDays: 36.0,
      networkPerpBaseMaxM: 150.0,
      unwrapConnCompMinArea40m: 500.0,
      unwrapConnCompMinArea80m: 150.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.5,
      ionosphericDelayMethod: "no",
      notes: "Short <=36 d temporal baselines reduce vegetation decorrelation; use 5x1 looks, shadowMask=yes, and GACOS (or PyAPS fallback) for valley stratified troposphere."
    },
    lBandAdaptation: {
      band: "L-band",
      sensorExamples: [
        "NISAR L-band GSLC/GUNW"
      ],
      wavelengthM: 0.2384035,
      maxPhaseGradientCmPerPx: 5.96,
      networkTempBaseMaxDays: 96.0,
      networkPerpBaseMaxM: 500.0,
      unwrapConnCompMinArea40m: 500.0,
      unwrapConnCompMinArea80m: 150.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.6,
      ionosphericDelayMethod: "split_spectrum",
      notes: "L-band penetrates forest canopy, supporting up to 96 d baselines and minTempCoh=0.60; scale connCompMinArea to 150 px on 80 m GUNW."
    },
    forbiddenConfigs: [
      "shadow_mask = false (retains layover/shadow geometric distortion artifacts on canyon walls)",
      "unwrap_conn_comp_min_area = 2500 on small rock slopes (discards valid localized landslide blocks)",
      "single-track only without ascending/descending visibility check"
    ],
    physicsRationale: "Alpine slopes suffer canopy decorrelation, steep stratified tropospheric delay, and geometric layover/shadow. Masking shadow pixels, shrinking bridging radius/min area to preserve localized slope blocks, and fitting a quadratic polynomial (order 2) captures accelerating landslide creep.",
    citations: [
      {
        label: "MintPy KirishimaAlos2DT23F2970 Template",
        url: "https://github.com/insarlab/MintPy/blob/main/docs/templates/KirishimaAlos2DT23F2970.template"
      },
      {
        label: "COMET-LiCSBAS Masking Thresholds",
        url: "https://github.com/comet-licsar/LiCSBAS/blob/main/bin/LiCSBAS15_mask_ts.py"
      }
    ]
  },
  {
    id: "mining_large_gradient_collapse",
    labelZh: "矿区大梯度塌陷",
    labelEn: "Mining Large-Gradient Subsidence & Collapse",
    summary: "Rapid high-gradient underground mining bowls where steep fringe rates approach the InSAR phase aliasing limit.",
    recommendedSop: "sop_02_local_sbas",
    recommendedSensors: [
      "NISAR L-band GSLC",
      "Sentinel-1 IW 6/12-day + POT"
    ],
    typicalRegions: [
      "Shendong / Ordos Coalfield",
      "Shanxi Mining Basin",
      "Upper Silesia Poland"
    ],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.4,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 24.0,
      networkPerpBaseMax: 150.0,
      networkConnNumMax: 2,
      referenceMinCoherence: 0.8,
      unwrapErrorMethod: "bridging",
      unwrapConnCompMinArea: 400.0,
      unwrapErrorBridgePtsRadius: 15,
      unwrapErrorRamp: "linear",
      inversionWeightFunc: "coh",
      inversionMaskDataset: "coherence",
      inversionMaskThreshold: 0.25,
      minTempCoh: 0.45,
      shadowMask: false,
      solidEarthTides: false,
      ionosphericDelayMethod: "no",
      tropoMethod: "pyaps",
      deramp: "linear",
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 4.0,
      timeFuncPolynomial: 2,
      timeFuncPeriodic: null,
      promptStepFuncDate: false,
      promptTimeFuncLog: false
    },
    hyp3: {
      looks: "5x1",
      applyWaterMask: true,
      phaseFilterParameter: 0.3
    },
    cBandAdaptation: {
      band: "C-band",
      sensorExamples: [
        "Sentinel-1 IW 6/12-day + POT"
      ],
      wavelengthM: 0.05546576,
      maxPhaseGradientCmPerPx: 1.38,
      networkTempBaseMaxDays: 24.0,
      networkPerpBaseMaxM: 150.0,
      unwrapConnCompMinArea40m: 400.0,
      unwrapConnCompMinArea80m: 150.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.45,
      ionosphericDelayMethod: "no",
      notes: "Keep baselines <=24 d with connNumMax=2 and light Goldstein filtering (0.3); escalate to Pixel Offset Tracking (POT) whenever gradient exceeds 1.38 cm/px."
    },
    lBandAdaptation: {
      band: "L-band",
      sensorExamples: [
        "NISAR L-band GSLC"
      ],
      wavelengthM: 0.2384035,
      maxPhaseGradientCmPerPx: 5.96,
      networkTempBaseMaxDays: 48.0,
      networkPerpBaseMaxM: 500.0,
      unwrapConnCompMinArea40m: 400.0,
      unwrapConnCompMinArea80m: 150.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.45,
      ionosphericDelayMethod: "split_spectrum",
      notes: "4.3x longer wavelength raises the aliasing ceiling to 5.96 cm/px before POT is required; keep connNumMax=2 and disable phase_closure on low-redundancy chains."
    },
    forbiddenConfigs: [
      "long temporal baselines (>36 d C-band) causing complete fringe aliasing inside active collapse bowls",
      "phase_closure on low-redundancy connNumMax=2 chains (lacks closed triangle redundancy)",
      "phase-only InSAR without POT escalation when gradient > 1.38 cm/px (C-band) or > 5.96 cm/px (L-band)"
    ],
    physicsRationale: "Active coal/ore extraction produces decimeter-to-meter displacement bowls within weeks. Only shortest-neighbor pairs (connNumMax=2), light phase filtering (0.3) to avoid smearing dense fringes, and coherence weighting preserve bowl edges; beyond one half-cycle per pixel (lambda/4, ~1.38 cm/px C-band or ~5.96 cm/px L-band), phase unwrapping fails physically and Pixel Offset Tracking (POT) is mandatory.",
    citations: [
      {
        label: "EarthScope 2026 MintPy NISAR Notebook",
        url: "https://github.com/isceplus/2026-earthscope_isceplus_course/blob/main/4.4_Intro_to_MintPy/smallbaselineApp_nisar.ipynb"
      },
      {
        label: "MintPy Unwrap Error & Network Discussion",
        url: "https://github.com/insarlab/MintPy/discussions/1033"
      }
    ]
  },
  {
    id: "volcanic_deformation",
    labelZh: "火山充排形变与喷发",
    labelEn: "Volcanic Inflation, Deflation & Eruption",
    summary: "High-relief volcanic edifices where summit inflation/deflation correlates strongly with elevation and can include eruptive steps.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    recommendedSensors: [
      "Sentinel-1 IW Asc+Desc",
      "NISAR L-band GUNW"
    ],
    typicalRegions: [
      "Fernandina Galapagos",
      "Kilauea Hawaii",
      "Campi Flegrei Italy",
      "Changbaishan"
    ],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.6,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 60.0,
      networkPerpBaseMax: 200.0,
      networkConnNumMax: null,
      referenceMinCoherence: 0.85,
      unwrapErrorMethod: "bridging+phase_closure",
      unwrapConnCompMinArea: 1000.0,
      unwrapErrorBridgePtsRadius: 50,
      unwrapErrorRamp: "linear",
      inversionWeightFunc: "var",
      inversionMaskDataset: "no",
      inversionMaskThreshold: 0.4,
      minTempCoh: 0.65,
      shadowMask: true,
      solidEarthTides: false,
      ionosphericDelayMethod: "no",
      tropoMethod: "pyaps",
      deramp: "linear",
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3.0,
      timeFuncPolynomial: 1,
      timeFuncPeriodic: null,
      promptStepFuncDate: true,
      promptTimeFuncLog: false
    },
    hyp3: {
      looks: "10x2",
      applyWaterMask: true,
      phaseFilterParameter: 0.55
    },
    cBandAdaptation: {
      band: "C-band",
      sensorExamples: [
        "Sentinel-1 IW Asc+Desc"
      ],
      wavelengthM: 0.05546576,
      maxPhaseGradientCmPerPx: 1.38,
      networkTempBaseMaxDays: 60.0,
      networkPerpBaseMaxM: 200.0,
      unwrapConnCompMinArea40m: 1000.0,
      unwrapConnCompMinArea80m: 250.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.65,
      ionosphericDelayMethod: "no",
      notes: "Never use height_correlation on volcanoes; combine PyAPS/GACOS weather models with stepFuncDate if an eruption or dike intrusion occurred."
    },
    lBandAdaptation: {
      band: "L-band",
      sensorExamples: [
        "NISAR L-band GUNW"
      ],
      wavelengthM: 0.2384035,
      maxPhaseGradientCmPerPx: 5.96,
      networkTempBaseMaxDays: 120.0,
      networkPerpBaseMaxM: 600.0,
      unwrapConnCompMinArea40m: 1000.0,
      unwrapConnCompMinArea80m: 250.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.65,
      ionosphericDelayMethod: "split_spectrum",
      notes: "L-band preserves coherence over vegetated volcano flanks and tolerates steeper magma-chamber inflation gradients; enable split_spectrum ionosphere correction and 250 px min area at 80 m."
    },
    forbiddenConfigs: [
      "tropo_method = height_correlation (volcanic inflation/deflation correlates spatially with edifice elevation and will be erased by DEM regression)"
    ],
    physicsRationale: "Magma chamber inflation or deflation peaks near the volcanic summit, making true ground deformation strongly collinear with topography. Empirical phase-elevation regression (height_correlation) systematically absorbs and destroys the volcanic signal; external numerical weather models (PyAPS/GACOS) must be used instead, with stepFuncDate configured for eruptive/intrusive discontinuities.",
    citations: [
      {
        label: "MintPy FernandinaSenDT128 Template",
        url: "https://github.com/insarlab/MintPy/blob/main/docs/templates/FernandinaSenDT128.txt"
      },
      {
        label: "MintPy GalapagosAlosAT133 Template",
        url: "https://github.com/insarlab/MintPy/blob/main/docs/templates/GalapagosAlosAT133.template"
      }
    ]
  },
  {
    id: "permafrost_seasonal_freeze_thaw",
    labelZh: "高寒冻土季节冻融",
    labelEn: "Alpine & Arctic Permafrost Freeze-Thaw",
    summary: "Wide-area permafrost basins with strong annual/semi-annual freeze-thaw heave-subsidence and winter-to-winter bridging pairs.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    recommendedSensors: [
      "NISAR L-band GUNW",
      "Sentinel-1 IW 6/12-day + Annual Winter Bridge"
    ],
    typicalRegions: [
      "Qinghai-Tibet Engineering Corridor (Beiluhe/Wudaoliang)",
      "North Slope Alaska"
    ],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.45,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: null,
      networkPerpBaseMax: 150.0,
      networkConnNumMax: null,
      referenceMinCoherence: 0.85,
      unwrapErrorMethod: "bridging+phase_closure",
      unwrapConnCompMinArea: 1000.0,
      unwrapErrorBridgePtsRadius: 50,
      unwrapErrorRamp: "linear",
      inversionWeightFunc: "var",
      inversionMaskDataset: "coherence",
      inversionMaskThreshold: 0.3,
      minTempCoh: 0.45,
      shadowMask: true,
      solidEarthTides: true,
      ionosphericDelayMethod: "no",
      tropoMethod: "pyaps",
      deramp: "no",
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3.0,
      timeFuncPolynomial: 1,
      timeFuncPeriodic: "1.0,0.5",
      promptStepFuncDate: false,
      promptTimeFuncLog: false
    },
    hyp3: {
      looks: "10x2",
      applyWaterMask: true,
      phaseFilterParameter: 0.65
    },
    cBandAdaptation: {
      band: "C-band",
      sensorExamples: [
        "Sentinel-1 IW 6/12-day + Annual Winter Bridge"
      ],
      wavelengthM: 0.05546576,
      maxPhaseGradientCmPerPx: 1.38,
      networkTempBaseMaxDays: null,
      networkPerpBaseMaxM: 150.0,
      unwrapConnCompMinArea40m: 1000.0,
      unwrapConnCompMinArea80m: 250.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.45,
      ionosphericDelayMethod: "no",
      notes: "Leave tempBaseMax unrestricted so ~365 d winter-to-winter pairs bridge summer thaw decorrelation; keep deramp=no and monitor fading-signal closure bias (avg_phase_bias_rad <= 1.0)."
    },
    lBandAdaptation: {
      band: "L-band",
      sensorExamples: [
        "NISAR L-band GUNW"
      ],
      wavelengthM: 0.2384035,
      maxPhaseGradientCmPerPx: 5.96,
      networkTempBaseMaxDays: null,
      networkPerpBaseMaxM: 500.0,
      unwrapConnCompMinArea40m: 1000.0,
      unwrapConnCompMinArea80m: 250.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.55,
      ionosphericDelayMethod: "split_spectrum",
      notes: "L-band retains stronger coherence across wet active-layer thaw and tundra vegetation, raising minTempCoh to 0.55; enable split_spectrum ionosphere removal at high latitudes."
    },
    forbiddenConfigs: [
      "deramp != no (removes broad regional permafrost subsidence and seasonal heave gradients)",
      "ignoring fading-signal closure phase bias when avg_phase_bias_rad > 1.0",
      "multi-year secular trend estimation from time spans < 2.0 years"
    ],
    physicsRationale: "Permafrost deformation spans tens to hundreds of kilometers with strong annual (1.0 yr) and semi-annual (0.5 yr) freeze-thaw cycles. Disabling deramp preserves regional thaw subsidence, enabling solidEarthTides corrects long-wavelength tidal ramps, and keeping annual winter-to-winter bridges mitigates summer soil-moisture fading-signal phase bias.",
    citations: [
      {
        label: "ASF OpenSARLab S1 Seasonal SBAS Recipe",
        url: "https://github.com/ASFOpenSARlab/opensarlab_MintPy_Recipe_Book/blob/main/S1_Seasonal_SBAS.ipynb"
      },
      {
        label: "COMET-LiCSBAS Masking & Phase Bias Guard",
        url: "https://github.com/comet-licsar/LiCSBAS/blob/main/bin/LiCSBAS15_mask_ts.py"
      }
    ]
  },
  {
    id: "earthquake_co_postseismic",
    labelZh: "地震同震与震后形变",
    labelEn: "Coseismic & Postseismic Deformation",
    summary: "Wide-swath tectonic fault rupture with coseismic step offsets and logarithmic postseismic afterslip/relaxation.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    recommendedSensors: [
      "Sentinel-1 IW Asc+Desc",
      "NISAR L-band GUNW + POT"
    ],
    typicalRegions: [
      "2019 Ridgecrest CA",
      "2023 Kahramanmaras Turkey",
      "2021 Maduo Qinghai"
    ],
    mintpy: {
      networkCoherenceBased: true,
      networkMinCoherence: 0.6,
      networkKeepMinSpanTree: true,
      networkTempBaseMax: 60.0,
      networkPerpBaseMax: 200.0,
      networkConnNumMax: null,
      referenceMinCoherence: 0.85,
      unwrapErrorMethod: "bridging",
      unwrapConnCompMinArea: 2500.0,
      unwrapErrorBridgePtsRadius: 50,
      unwrapErrorRamp: "linear",
      inversionWeightFunc: "var",
      inversionMaskDataset: "no",
      inversionMaskThreshold: 0.4,
      minTempCoh: 0.65,
      shadowMask: true,
      solidEarthTides: true,
      ionosphericDelayMethod: "split_spectrum",
      tropoMethod: "pyaps",
      deramp: "no",
      topographicResidual: true,
      topographicResidualPolyOrder: 2,
      residualRmsCutoff: 3.0,
      timeFuncPolynomial: 1,
      timeFuncPeriodic: null,
      promptStepFuncDate: true,
      promptTimeFuncLog: true
    },
    hyp3: {
      looks: "20x4",
      applyWaterMask: true,
      phaseFilterParameter: 0.45
    },
    cBandAdaptation: {
      band: "C-band",
      sensorExamples: [
        "Sentinel-1 IW Asc+Desc"
      ],
      wavelengthM: 0.05546576,
      maxPhaseGradientCmPerPx: 1.38,
      networkTempBaseMaxDays: 60.0,
      networkPerpBaseMaxM: 200.0,
      unwrapConnCompMinArea40m: 2500.0,
      unwrapConnCompMinArea80m: 400.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.65,
      ionosphericDelayMethod: "split_spectrum",
      notes: "Keep deramp=no to preserve far-field elastic coseismic lobe; use bridging (not blind phase_closure) across surface rupture and configure stepFuncDate + timeFunc.log."
    },
    lBandAdaptation: {
      band: "L-band",
      sensorExamples: [
        "NISAR L-band GUNW + POT"
      ],
      wavelengthM: 0.2384035,
      maxPhaseGradientCmPerPx: 5.96,
      networkTempBaseMaxDays: 120.0,
      networkPerpBaseMaxM: 600.0,
      unwrapConnCompMinArea40m: 2500.0,
      unwrapConnCompMinArea80m: 400.0,
      unwrapErrorRamp: "linear",
      minTempCoh: 0.65,
      ionosphericDelayMethod: "split_spectrum",
      notes: "L-band tracks steeper near-fault deformation (up to 5.96 cm/px before POT) and requires split_spectrum ionospheric correction plus 400 px connCompMinArea at 80 m GUNW."
    },
    forbiddenConfigs: [
      "deramp != no (fits and removes the genuine long-wavelength elastic coseismic deformation field)",
      "blind phase_closure across a surface-rupturing fault without stepFuncDate"
    ],
    physicsRationale: "Earthquake deformation generates a broad elastic ramp across the entire radar frame. Applying linear/quadratic deramping destroys the true tectonic signal; instead use solidEarthTides + split_spectrum ionospheric correction + PyAPS, disable deramp, and model the mainshock with stepFuncDate and postseismic decay with timeFunc.log.",
    citations: [
      {
        label: "MintPy RidgecrestSenDT71 Template",
        url: "https://github.com/insarlab/MintPy/blob/main/docs/templates/RidgecrestSenDT71.txt"
      },
      {
        label: "EarthScope 2026 MintPy NISAR Notebook",
        url: "https://github.com/isceplus/2026-earthscope_isceplus_course/blob/main/4.4_Intro_to_MintPy/smallbaselineApp_nisar.ipynb"
      }
    ]
  }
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

function normalizeUnwrapMethodAlias(raw: string | null | undefined): string {
  const lower = (raw ?? 'no').trim().toLowerCase().replace(/-/g, '_');
  if (lower === 'bridging_phase_closure') {
    return 'bridging+phase_closure';
  }
  return lower;
}

/**
 * Normalizes comma-separated stepFuncDate tokens into MintPy's compact
 * `YYYYMMDD[,YYYYMMDD...]` / `YYYYMMDDTHHMM` form.
 * Rejects control characters, empty tokens, non-strict date syntax (e.g. `2023-2-6`),
 * invalid calendar dates, and years outside `1990..=2100`.
 * Returns `null` when empty or invalid.
 */
export function normalizeStepFuncDateForMintpy(
  raw: string | null | undefined,
): string | null {
  if (raw == null) {
    return null;
  }
  if (/[\r\n\0\u2028\u2029]/.test(raw)) {
    return null;
  }
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  const tokens = trimmed.split(',').map((t) => t.trim());
  if (tokens.some((t) => !t)) {
    return null;
  }
  const normalized: string[] = [];
  for (const token of tokens) {
    let yearStr: string;
    let monthStr: string;
    let dayStr: string;
    let timeSuffix = '';

    const isoMatch = /^(\d{4})-(\d{2})-(\d{2})$/.exec(token);
    if (isoMatch) {
      [, yearStr, monthStr, dayStr] = isoMatch;
    } else {
      const compactMatch = /^(\d{4})(\d{2})(\d{2})(?:T(\d{2})(\d{2}))?$/.exec(token);
      if (!compactMatch) {
        return null;
      }
      [, yearStr, monthStr, dayStr] = compactMatch;
      if (compactMatch[4] !== undefined && compactMatch[5] !== undefined) {
        const hour = Number(compactMatch[4]);
        const minute = Number(compactMatch[5]);
        if (hour < 0 || hour > 23 || minute < 0 || minute > 59) {
          return null;
        }
        timeSuffix = `T${compactMatch[4]}${compactMatch[5]}`;
      }
    }

    const year = Number(yearStr);
    const month = Number(monthStr);
    const day = Number(dayStr);
    if (year < 1990 || year > 2100 || month < 1 || month > 12 || day < 1 || day > 31) {
      return null;
    }
    const probe = new Date(Date.UTC(year, month - 1, day));
    if (
      probe.getUTCFullYear() !== year ||
      probe.getUTCMonth() !== month - 1 ||
      probe.getUTCDate() !== day
    ) {
      return null;
    }
    normalized.push(`${yearStr}${monthStr}${dayStr}${timeSuffix}`);
  }
  return normalized.join(',');
}

/** Validates empty or comma-separated YYYY-MM-DD / YYYYMMDD / YYYYMMDDTHHMM stepFuncDate tokens. */
export function isValidStepFuncDateInput(raw: string | null | undefined): boolean {
  if (raw == null) {
    return true;
  }
  if (/[\r\n\0\u2028\u2029]/.test(raw)) {
    return false;
  }
  if (!raw.trim()) {
    return true;
  }
  return normalizeStepFuncDateForMintpy(raw) !== null;
}

export function evaluatePresetDrift(
  preset: InsarEmpiricalPresetSpec,
  currentMintPy: Partial<InsarPresetMintPyParams>,
  sourceKind?: string | null,
): PresetDriftResult {
  const overriddenKeys: string[] = [];
  const base = preset.mintpy;
  const isNisar = sourceKind === 'nisar_gunw';
  for (const key of Object.keys(currentMintPy) as Array<keyof InsarPresetMintPyParams>) {
    const candidate = currentMintPy[key];
    if (candidate === undefined) {
      continue;
    }
    if (key === 'unwrapErrorMethod') {
      if (
        normalizeUnwrapMethodAlias(String(candidate)) !==
        normalizeUnwrapMethodAlias(String(base[key]))
      ) {
        overriddenKeys.push(key);
      }
      continue;
    }
    if (key === 'inversionMaskDataset' && isNisar) {
      if (candidate !== 'avgSpatialCoh') {
        overriddenKeys.push(key);
      }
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

export type InsarPresetRedlineSeverity = 'error' | 'warning' | 'info';

export type InsarPresetRedlineCode =
  | 'coseismic_deramp'
  | 'volcano_deramp'
  | 'permafrost_deramp'
  | 'tropo_height_correlation_bias'
  | 'l_band_ionosphere_off'
  | 'nisar_zero_redundancy_coh'
  | 'coseismic_missing_step_date'
  | 'invalid_step_func_date'
  | 'mining_phase_closure_low_redundancy';

export interface InsarPresetRedlineWarning {
  code: InsarPresetRedlineCode;
  severity: InsarPresetRedlineSeverity;
  field:
    | 'deramp'
    | 'tropoMethod'
    | 'nisarApplyIonosphere'
    | 'inversionMaskDataset'
    | 'topographicResidualStepFuncDate'
    | 'unwrapErrorMethod';
}

export interface InsarPresetRedlineInput {
  presetId?: InsarStudyAreaPresetId | null;
  deramp?: string | null;
  tropoMethod?: string | null;
  unwrapErrorMethod?: string | null;
  topographicResidual?: boolean;
  topographicResidualStepFuncDate?: string | null;
  sourceKind?: 'hyp3' | 'nisar_gunw' | string | null;
  nisarApplyIonosphere?: boolean;
  inversionMaskDataset?: string | null;
}

/** Evaluates active MintPy parameters against physical redlines from the 6-scenario KB. */
export function evaluateInsarPresetRedlines(
  input: InsarPresetRedlineInput,
): InsarPresetRedlineWarning[] {
  const out: InsarPresetRedlineWarning[] = [];
  const preset = input.presetId ?? null;
  const deramp = (input.deramp ?? 'no').trim().toLowerCase();
  const tropo = (input.tropoMethod ?? 'no').trim().toLowerCase();
  const unwrap = normalizeUnwrapMethodAlias(input.unwrapErrorMethod);
  const maskDataset = (input.inversionMaskDataset ?? '').trim();
  const isNisar = input.sourceKind === 'nisar_gunw';

  if (preset === 'earthquake_co_postseismic' && deramp !== 'no') {
    out.push({ code: 'coseismic_deramp', severity: 'error', field: 'deramp' });
  } else if (preset === 'volcanic_deformation' && deramp !== 'no') {
    out.push({ code: 'volcano_deramp', severity: 'warning', field: 'deramp' });
  } else if (preset === 'permafrost_seasonal_freeze_thaw' && deramp !== 'no') {
    out.push({ code: 'permafrost_deramp', severity: 'warning', field: 'deramp' });
  }
  if ((preset === 'urban_subsidence' || preset === 'volcanic_deformation') && tropo === 'height_correlation') {
    out.push({ code: 'tropo_height_correlation_bias', severity: 'warning', field: 'tropoMethod' });
  }
  if (preset === 'mining_large_gradient_collapse' && unwrap.includes('phase_closure')) {
    out.push({ code: 'mining_phase_closure_low_redundancy', severity: 'warning', field: 'unwrapErrorMethod' });
  }
  if (isNisar && input.nisarApplyIonosphere === false) {
    out.push({ code: 'l_band_ionosphere_off', severity: 'warning', field: 'nisarApplyIonosphere' });
  }
  if (isNisar && maskDataset !== 'avgSpatialCoh') {
    out.push({ code: 'nisar_zero_redundancy_coh', severity: 'info', field: 'inversionMaskDataset' });
  }
  if (!isValidStepFuncDateInput(input.topographicResidualStepFuncDate)) {
    out.push({ code: 'invalid_step_func_date', severity: 'error', field: 'topographicResidualStepFuncDate' });
  } else if (
    (preset === 'earthquake_co_postseismic' || preset === 'volcanic_deformation') &&
    input.topographicResidual &&
    !(input.topographicResidualStepFuncDate ?? '').trim()
  ) {
    out.push({ code: 'coseismic_missing_step_date', severity: 'info', field: 'topographicResidualStepFuncDate' });
  }
  return out;
}
