export type InsarStudyAreaPresetId =
  | 'urban_subsidence'
  | 'alpine_vegetated_landslide'
  | 'mining_large_gradient_collapse'
  | 'volcanic_deformation'
  | 'permafrost_seasonal_freeze_thaw'
  | 'earthquake_co_postseismic';

export type InsarRadarBand = 'c_band' | 'l_band';

export type InsarWorkflowMode =
  | 'mintpy_sbas'
  | 'dinsar_single_pair'
  | 'dinsar_single_pair_or_mintpy_postseismic';

export interface InsarPresetCitation {
  label: string;
  url: string;
}

export interface InsarDinsarPresetParams {
  recommendedLooks: string;
  phaseFilterParameter: number;
  unwrapMethod: string;
  escalateToPotAboveGradientCmPerPx: number;
  notes: string;
}

export interface InsarValidityBoundary {
  code: string;
  metric: string;
  cBandLimit: string;
  lBandLimit: string;
  action: string;
  rationale: string;
}

export interface InsarFailureWarning {
  code: string;
  severity: 'critical' | 'warning';
  triggerCondition: string;
  message: string;
  mitigation: string;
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
  labelJa: string;
  summary: string;
  recommendedSop: string;
  workflowMode: InsarWorkflowMode;
  recommendedSensors: string[];
  typicalRegions: string[];
  mintpy: InsarPresetMintPyParams;
  hyp3: InsarPresetHyp3Params;
  dinsarPreset: InsarDinsarPresetParams | null;
  cBandAdaptation: InsarPresetBandAdaptation;
  lBandAdaptation: InsarPresetBandAdaptation;
  validityBoundaries: InsarValidityBoundary[];
  failureWarnings: InsarFailureWarning[];
  forbiddenConfigs: string[];
  physicsRationale: string;
  citations: InsarPresetCitation[];
  additionalCitations?: InsarPresetCitation[];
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
    labelJa: "都市・沖積平野の地盤沈下",
    summary: "High-coherence urban basins and alluvial plains with groundwater-driven subsidence and seasonal aquifer rebound.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    workflowMode: "mintpy_sbas",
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
    dinsarPreset: null,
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
    validityBoundaries: [
      {
        code: "VB_URBAN_GRADIENT_LIMIT",
        metric: "max_phase_gradient_cm_per_px",
        cBandLimit: "<= 1.38 cm/px",
        lBandLimit: "<= 5.96 cm/px",
        action: "escalate_to_pot_or_shorter_baseline",
        rationale: "Exceeding one quarter-wavelength per pixel causes wrapped phase aliasing in localized rapid subsidence bowls."
      },
      {
        code: "VB_URBAN_NO_HEIGHT_CORRELATION",
        metric: "tropo_method",
        cBandLimit: "pyaps | gacos | opera (never height_correlation)",
        lBandLimit: "pyaps | gacos | opera (never height_correlation)",
        action: "switch_to_weather_model",
        rationale: "Flat alluvial basins lack elevation dynamic range so empirical DEM phase regression aliases subsidence into troposphere."
      },
      {
        code: "VB_URBAN_LBAND_IONO",
        metric: "ionospheric_delay_method",
        cBandLimit: "no (optional)",
        lBandLimit: "split_spectrum",
        action: "enable_split_spectrum_for_l_band",
        rationale: "L-band ionospheric delay scales as wavelength squared (~18.5x stronger than C-band)."
      }
    ],
    failureWarnings: [
      {
        code: "INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN",
        severity: "critical",
        triggerCondition: "tropo_method == height_correlation",
        message: "Empirical height_correlation troposphere correction is ill-conditioned on flat urban basins and can bias subsidence estimates.",
        mitigation: "Switch mintpy.troposphericDelay.method to pyaps (ERA5), gacos, or opera."
      },
      {
        code: "INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED",
        severity: "critical",
        triggerCondition: "estimated_gradient_cm_per_px > band_max_gradient",
        message: "Estimated displacement gradient exceeds the half-cycle/pixel phase aliasing ceiling for this radar band.",
        mitigation: "Shorten temporal baselines, switch to L-band, or escalate to Pixel Offset Tracking (POT)."
      }
    ],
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
    ],
    additionalCitations: [
      {
        label: "Yunjun et al. (2019) MintPy CAGEO",
        url: "https://doi.org/10.1016/j.cageo.2019.104331"
      }
    ]
  },
  {
    id: "alpine_vegetated_landslide",
    labelZh: "高山峡谷/植被滑坡",
    labelEn: "Alpine Canyon & Vegetated Landslide",
    labelJa: "高山渓谷・植生域の地すべり",
    summary: "Steep vegetated canyons with strong topographic stratification, radar layover/shadow, and localized slope creep.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    workflowMode: "mintpy_sbas",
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
    dinsarPreset: null,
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
    validityBoundaries: [
      {
        code: "VB_ALPINE_SHADOW_MASK",
        metric: "shadow_mask",
        cBandLimit: "true (mandatory)",
        lBandLimit: "true (mandatory)",
        action: "enable_shadow_mask",
        rationale: "Canyon walls exhibit severe radar layover and shadow; unmasked distortion corrupts slope velocity fields."
      },
      {
        code: "VB_ALPINE_STRATIFIED_TROPO",
        metric: "tropo_method",
        cBandLimit: "gacos | pyaps | opera",
        lBandLimit: "gacos | pyaps | opera",
        action: "enable_stratified_tropo_model",
        rationale: "High relief (>1000 m) creates strong stratified tropospheric delay that mimics elevation-dependent slope creep."
      },
      {
        code: "VB_ALPINE_NO_HEIGHT_CORRELATION",
        metric: "tropo_method",
        cBandLimit: "gacos | pyaps | opera (never height_correlation)",
        lBandLimit: "gacos | pyaps | opera (never height_correlation)",
        action: "use_weather_model_tropo",
        rationale: "Empirical phase-elevation regression (height_correlation) can absorb elevation-correlated alpine slope creep."
      },
      {
        code: "VB_ALPINE_CONNCOMP_AREA",
        metric: "unwrap_conn_comp_min_area",
        cBandLimit: "<= 1000 px (recommended 500 px at 40 m)",
        lBandLimit: "<= 400 px (recommended 150 px at 80 m)",
        action: "reduce_conncomp_min_area",
        rationale: "Oversized connected-component area thresholds discard valid localized landslide blocks."
      }
    ],
    failureWarnings: [
      {
        code: "INSAR_WARN_SHADOW_MASK_DISABLED",
        severity: "warning",
        triggerCondition: "shadow_mask == false",
        message: "Disabling mintpy.networkInversion.shadowMask on steep alpine canyons retains layover/shadow artifacts.",
        mitigation: "Enable mintpy.networkInversion.shadowMask = yes and verify ascending/descending visibility."
      },
      {
        code: "INSAR_WARN_STRATIFIED_TROPO_MISSING",
        severity: "warning",
        triggerCondition: "tropo_method == no",
        message: "Stratified tropospheric delay correction is disabled on steep alpine terrain.",
        mitigation: "Enable mintpy.troposphericDelay.method = gacos or pyaps (ERA5)."
      },
      {
        code: "INSAR_WARN_CONNCOMP_MIN_AREA_TOO_LARGE",
        severity: "warning",
        triggerCondition: "unwrap_conn_comp_min_area >= 2000",
        message: "Large unwrap_conn_comp_min_area (>=2000 px) may drop localized alpine landslide blocks.",
        mitigation: "Lower mintpy.unwrapError.connCompMinArea to 500 px (40 m) or 150 px (80 m GUNW)."
      }
    ],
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
    ],
    additionalCitations: [
      {
        label: "Morishita et al. (2020) LiCSBAS Remote Sensing",
        url: "https://doi.org/10.3390/rs12030424"
      }
    ]
  },
  {
    id: "mining_large_gradient_collapse",
    labelZh: "矿区大梯度塌陷",
    labelEn: "Mining Large-Gradient Subsidence & Collapse",
    labelJa: "鉱山大勾配沈下・陥没",
    summary: "Rapid high-gradient underground mining bowls where steep fringe rates approach the InSAR phase aliasing limit.",
    recommendedSop: "sop_02_local_sbas",
    workflowMode: "mintpy_sbas",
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
    dinsarPreset: {
      recommendedLooks: "5x1",
      phaseFilterParameter: 0.3,
      unwrapMethod: "bridging",
      escalateToPotAboveGradientCmPerPx: 1.38,
      notes: "For single-pair active longwall panels, use shortest 6/12-day C-band or 12/24-day L-band pair and switch to Pixel Offset Tracking (POT) inside aliased collapse centers."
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
    validityBoundaries: [
      {
        code: "VB_MINING_FRINGE_ALIASING",
        metric: "max_phase_gradient_cm_per_px",
        cBandLimit: "<= 1.38 cm/px",
        lBandLimit: "<= 5.96 cm/px",
        action: "escalate_to_pot",
        rationale: "Active mining collapse exceeds lambda/4 per pixel and physically aliases phase unwrapping."
      },
      {
        code: "VB_MINING_TEMP_BASELINE",
        metric: "network_temp_base_max_days",
        cBandLimit: "<= 24 days",
        lBandLimit: "<= 48 days",
        action: "cap_temporal_baseline",
        rationale: "Long temporal baselines accumulate multiple unresolvable fringes inside active extraction bowls."
      },
      {
        code: "VB_MINING_LOW_REDUNDANCY_CLOSURE",
        metric: "unwrap_error_method",
        cBandLimit: "bridging (avoid phase_closure when connNumMax <= 2)",
        lBandLimit: "bridging (avoid phase_closure when connNumMax <= 2)",
        action: "use_bridging_only",
        rationale: "Shortest-neighbor chains (connNumMax=2) lack closed triangle redundancy required by phase_closure."
      }
    ],
    failureWarnings: [
      {
        code: "INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED",
        severity: "critical",
        triggerCondition: "estimated_gradient_cm_per_px > band_max_gradient",
        message: "Mining collapse gradient exceeds the radar phase aliasing limit; phase-only InSAR will underestimate subsidence.",
        mitigation: "Escalate to Pixel Offset Tracking (POT) or L-band NISAR/ALOS-2 with shortest baselines."
      },
      {
        code: "INSAR_WARN_MINING_TEMPORAL_BASELINE_TOO_LONG",
        severity: "warning",
        triggerCondition: "network_temp_base_max > 24d (C-band) or > 48d (L-band)",
        message: "Temporal baseline exceeds recommended limit for rapid mining collapse.",
        mitigation: "Cap mintpy.network.tempBaseMax to <=24 d (C-band) or <=48 d (L-band) with connNumMax=2."
      },
      {
        code: "INSAR_WARN_PHASE_CLOSURE_LOW_REDUNDANCY",
        severity: "warning",
        triggerCondition: "unwrap_error_method includes phase_closure and network_conn_num_max <= 2",
        message: "phase_closure is unreliable on low-redundancy nearest-neighbor mining networks (connNumMax <= 2).",
        mitigation: "Use mintpy.unwrapError.method = bridging (with conncomp) or increase network redundancy where coherence permits."
      }
    ],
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
    labelJa: "火山の膨張・収縮および噴火",
    summary: "High-relief volcanic edifices where summit inflation/deflation correlates strongly with elevation and can include eruptive steps.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    workflowMode: "mintpy_sbas",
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
    dinsarPreset: null,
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
    validityBoundaries: [
      {
        code: "VB_VOLCANO_NO_HEIGHT_CORRELATION",
        metric: "tropo_method",
        cBandLimit: "pyaps | gacos | opera (never height_correlation)",
        lBandLimit: "pyaps | gacos | opera (never height_correlation)",
        action: "use_weather_model_tropo",
        rationale: "Volcanic summit inflation is strongly collinear with edifice topography; height_correlation erases true magmatic deformation."
      },
      {
        code: "VB_VOLCANO_STRATIFIED_TROPO",
        metric: "tropo_method",
        cBandLimit: "pyaps | gacos | opera (not no)",
        lBandLimit: "pyaps | gacos | opera (not no)",
        action: "enable_stratified_tropo",
        rationale: "Steep volcanic cones produce large stratified tropospheric delays easily mistaken for magma inflation."
      },
      {
        code: "VB_VOLCANO_SHADOW_MASK",
        metric: "shadow_mask",
        cBandLimit: "true",
        lBandLimit: "true",
        action: "enable_shadow_mask",
        rationale: "Caldera rims and steep flanks experience radar layover/shadow."
      }
    ],
    failureWarnings: [
      {
        code: "INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN",
        severity: "critical",
        triggerCondition: "tropo_method == height_correlation",
        message: "height_correlation removes genuine volcanic inflation/deflation that correlates with summit elevation.",
        mitigation: "Switch mintpy.troposphericDelay.method to pyaps (ERA5) or gacos."
      },
      {
        code: "INSAR_WARN_STRATIFIED_TROPO_MISSING",
        severity: "warning",
        triggerCondition: "tropo_method == no",
        message: "Tropospheric delay correction is disabled on a high-relief volcanic edifice.",
        mitigation: "Enable mintpy.troposphericDelay.method = pyaps or gacos to separate stratified atmosphere from magma inflation."
      }
    ],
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
    labelJa: "高山・極域永久凍土の季節凍融",
    summary: "Wide-area permafrost basins with strong annual/semi-annual freeze-thaw heave-subsidence and winter-to-winter bridging pairs.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    workflowMode: "mintpy_sbas",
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
    dinsarPreset: null,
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
    validityBoundaries: [
      {
        code: "VB_PERMAFROST_NO_DERAMP",
        metric: "deramp",
        cBandLimit: "no",
        lBandLimit: "no",
        action: "disable_deramp",
        rationale: "Regional permafrost thaw subsidence spans wide basins and is removed by frame-wide deramping."
      },
      {
        code: "VB_PERMAFROST_MIN_TIME_SPAN",
        metric: "stack_span_years",
        cBandLimit: ">= 2.0 years",
        lBandLimit: ">= 1.5 years (recommended >= 2.0 years)",
        action: "extend_time_series_span",
        rationale: "Short spans (C-band < 2.0 yr; L-band < 1.5 yr, >= 2.0 yr recommended) cannot separate multi-year permafrost degradation from seasonal freeze-thaw oscillation."
      },
      {
        code: "VB_PERMAFROST_WINTER_BRIDGE",
        metric: "network_temp_base_max_days",
        cBandLimit: "unrestricted (allow ~365 d winter-to-winter pairs)",
        lBandLimit: "unrestricted (allow ~365 d winter-to-winter pairs)",
        action: "allow_annual_winter_bridge",
        rationale: "Winter-to-winter pairs mitigate summer soil-moisture fading-signal closure bias."
      }
    ],
    failureWarnings: [
      {
        code: "INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL",
        severity: "critical",
        triggerCondition: "deramp != no",
        message: "Enabling deramp on permafrost basins removes genuine regional thaw subsidence and seasonal heave gradients.",
        mitigation: "Set mintpy.deramp = no and enable mintpy.solidEarthTides = yes."
      },
      {
        code: "INSAR_WARN_PERMAFROST_SHORT_TIME_SPAN",
        severity: "warning",
        triggerCondition: "stack_span_years < 2.0 (C-band) or < 1.5 (L-band)",
        message: "Time-series span is too short for this radar band, making secular permafrost trend inseparable from seasonal freeze-thaw.",
        mitigation: "Extend stack to >=2.0 years (C-band) or >=1.5 years (L-band) with annual winter-to-winter bridging pairs and timeFunc.periodic = 1.0,0.5."
      }
    ],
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
    labelJa: "地震の地震時・余効変動",
    summary: "Wide-swath tectonic fault rupture with coseismic step offsets and logarithmic postseismic afterslip/relaxation.",
    recommendedSop: "sop_03_hyp3_mintpy_sbas",
    workflowMode: "dinsar_single_pair_or_mintpy_postseismic",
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
    dinsarPreset: {
      recommendedLooks: "20x4",
      phaseFilterParameter: 0.45,
      unwrapMethod: "bridging",
      escalateToPotAboveGradientCmPerPx: 1.38,
      notes: "For rapid coseismic mapping (Mw >= 6.0), run single-pair D-InSAR bracketing the mainshock with ascending+descending tracks and add Pixel Offset Tracking across near-field surface rupture."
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
    validityBoundaries: [
      {
        code: "VB_QUAKE_NO_DERAMP",
        metric: "deramp",
        cBandLimit: "no (mandatory)",
        lBandLimit: "no (mandatory)",
        action: "disable_deramp",
        rationale: "Elastic coseismic deformation spans the entire radar frame and is destroyed by linear/quadratic deramp."
      },
      {
        code: "VB_QUAKE_STEP_FUNC_DATE",
        metric: "topographic_residual_step_func_date",
        cBandLimit: "mainshock YYYYMMDD or YYYYMMDDTHHMM",
        lBandLimit: "mainshock YYYYMMDD or YYYYMMDDTHHMM",
        action: "configure_step_func_date",
        rationale: "Without stepFuncDate, topographic residual estimation absorbs the coseismic discontinuity."
      },
      {
        code: "VB_QUAKE_NEAR_FIELD_ALIASING",
        metric: "max_phase_gradient_cm_per_px",
        cBandLimit: "<= 1.38 cm/px",
        lBandLimit: "<= 5.96 cm/px",
        action: "escalate_to_pot_for_near_field",
        rationale: "Surface-rupturing faults decorrelate and alias phase near the fault trace; combine InSAR with POT."
      }
    ],
    failureWarnings: [
      {
        code: "INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL",
        severity: "critical",
        triggerCondition: "deramp != no",
        message: "Enabling deramp on coseismic/postseismic stacks removes the genuine elastic tectonic deformation field.",
        mitigation: "Keep mintpy.deramp = no and rely on solidEarthTides + split_spectrum + PyAPS."
      },
      {
        code: "INSAR_WARN_COSEISMIC_STEP_DATE_MISSING",
        severity: "warning",
        triggerCondition: "topographic_residual_step_func_date is empty",
        message: "Mainshock stepFuncDate is not set for a coseismic/postseismic scenario.",
        mitigation: "Set mintpy.topographicResidual.stepFuncDate to the mainshock date (YYYYMMDD or YYYYMMDDTHHMM) and configure mintpy.timeFunc.log for postseismic relaxation."
      }
    ],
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
    ],
    additionalCitations: [
      {
        label: "Staniewicz et al. (2024) Dolphin JOSS",
        url: "https://doi.org/10.21105/joss.06997"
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
    dinsarPreset: preset.dinsarPreset ? { ...preset.dinsarPreset } : null,
    cBandAdaptation: {
      ...preset.cBandAdaptation,
      sensorExamples: [...preset.cBandAdaptation.sensorExamples],
    },
    lBandAdaptation: {
      ...preset.lBandAdaptation,
      sensorExamples: [...preset.lBandAdaptation.sensorExamples],
    },
    validityBoundaries: preset.validityBoundaries.map((vb) => ({ ...vb })),
    failureWarnings: preset.failureWarnings.map((fw) => ({ ...fw })),
    forbiddenConfigs: [...preset.forbiddenConfigs],
    citations: preset.citations.map((c) => ({ ...c })),
    additionalCitations: preset.additionalCitations
      ? preset.additionalCitations.map((c) => ({ ...c }))
      : undefined,
  }));
}

export function getBandAdaptation(
  preset: InsarEmpiricalPresetSpec,
  band: InsarRadarBand,
): InsarPresetBandAdaptation {
  return band === 'l_band' ? preset.lBandAdaptation : preset.cBandAdaptation;
}

export function getAllPresetCitations(
  preset: InsarEmpiricalPresetSpec,
): InsarPresetCitation[] {
  const seen = new Set<string>();
  const merged: InsarPresetCitation[] = [];
  for (const c of [...preset.citations, ...(preset.additionalCitations ?? [])]) {
    if (!seen.has(c.url)) {
      seen.add(c.url);
      merged.push(c);
    }
  }
  return merged;
}

export function getEffectivePresetMintPyForBand(
  preset: InsarEmpiricalPresetSpec,
  band: InsarRadarBand,
): InsarPresetMintPyParams {
  const adaptation = getBandAdaptation(preset, band);
  return {
    ...preset.mintpy,
    networkTempBaseMax: adaptation.networkTempBaseMaxDays,
    networkPerpBaseMax: adaptation.networkPerpBaseMaxM,
    unwrapConnCompMinArea:
      band === 'l_band'
        ? adaptation.unwrapConnCompMinArea80m
        : preset.mintpy.unwrapConnCompMinArea,
    unwrapErrorRamp: adaptation.unwrapErrorRamp,
    inversionMaskDataset:
      band === 'l_band' ? 'avgSpatialCoh' : preset.mintpy.inversionMaskDataset,
    minTempCoh: adaptation.minTempCoh,
    ionosphericDelayMethod: adaptation.ionosphericDelayMethod,
  };
}

function mergeUniqueCitations(
  primary: readonly InsarPresetCitation[] | undefined,
  secondary: readonly InsarPresetCitation[] | undefined,
): InsarPresetCitation[] {
  const seen = new Set<string>();
  const merged: InsarPresetCitation[] = [];
  for (const c of [...(primary ?? []), ...(secondary ?? [])]) {
    if (!c?.url || seen.has(c.url)) continue;
    seen.add(c.url);
    merged.push({ label: c.label, url: c.url });
  }
  return merged;
}

/**
 * Hydrates a raw or legacy IPC preset payload against the local static SSOT
 * fallback so missing optional fields never crash UI rendering.
 */
export function hydrateInsarStudyAreaPreset(
  raw: Partial<InsarEmpiricalPresetSpec> & { id: InsarStudyAreaPresetId },
): InsarEmpiricalPresetSpec {
  const fallback = getInsarStudyAreaPresetById(raw.id);
  const rawCitations = Array.isArray(raw.citations) ? raw.citations : [];
  const fallbackAllCitations = fallback ? getAllPresetCitations(fallback) : [];
  const primaryCitations = rawCitations.length > 0
    ? mergeUniqueCitations(rawCitations, [])
    : mergeUniqueCitations(fallback?.citations, []);
  const primaryUrls = new Set(primaryCitations.map((c) => c.url));
  const extraCitations = mergeUniqueCitations(
    raw.additionalCitations,
    fallbackAllCitations,
  ).filter((c) => !primaryUrls.has(c.url));

  const rawC = raw.cBandAdaptation ?? fallback?.cBandAdaptation;
  const rawL = raw.lBandAdaptation ?? fallback?.lBandAdaptation;
  const baseMintpy = fallback?.mintpy ?? raw.mintpy!;
  const baseHyp3 = fallback?.hyp3 ?? raw.hyp3!;

  return {
    id: raw.id,
    labelZh: raw.labelZh ?? fallback?.labelZh ?? raw.id,
    labelEn: raw.labelEn ?? fallback?.labelEn ?? raw.id,
    labelJa: raw.labelJa ?? fallback?.labelJa ?? raw.labelEn ?? fallback?.labelEn ?? raw.id,
    summary: raw.summary ?? fallback?.summary ?? '',
    recommendedSop: raw.recommendedSop ?? fallback?.recommendedSop ?? 'sop_03_hyp3_mintpy_sbas',
    workflowMode: raw.workflowMode ?? fallback?.workflowMode ?? 'mintpy_sbas',
    recommendedSensors: Array.isArray(raw.recommendedSensors)
      ? [...raw.recommendedSensors]
      : [...(fallback?.recommendedSensors ?? [])],
    typicalRegions: Array.isArray(raw.typicalRegions)
      ? [...raw.typicalRegions]
      : [...(fallback?.typicalRegions ?? [])],
    mintpy: { ...baseMintpy, ...(raw.mintpy ?? {}) },
    hyp3: { ...baseHyp3, ...(raw.hyp3 ?? {}) },
    dinsarPreset: raw.dinsarPreset
      ? { ...raw.dinsarPreset }
      : fallback?.dinsarPreset
        ? { ...fallback.dinsarPreset }
        : null,
    cBandAdaptation: {
      ...(fallback?.cBandAdaptation ?? rawC!),
      ...(rawC ?? {}),
      sensorExamples: Array.isArray(rawC?.sensorExamples)
        ? [...rawC.sensorExamples]
        : [...(fallback?.cBandAdaptation.sensorExamples ?? [])],
    },
    lBandAdaptation: {
      ...(fallback?.lBandAdaptation ?? rawL!),
      ...(rawL ?? {}),
      sensorExamples: Array.isArray(rawL?.sensorExamples)
        ? [...rawL.sensorExamples]
        : [...(fallback?.lBandAdaptation.sensorExamples ?? [])],
    },
    validityBoundaries: Array.isArray(raw.validityBoundaries)
      ? raw.validityBoundaries.map((vb) => ({ ...vb }))
      : (fallback?.validityBoundaries ?? []).map((vb) => ({ ...vb })),
    failureWarnings: Array.isArray(raw.failureWarnings)
      ? raw.failureWarnings.map((fw) => ({ ...fw }))
      : (fallback?.failureWarnings ?? []).map((fw) => ({ ...fw })),
    forbiddenConfigs: Array.isArray(raw.forbiddenConfigs)
      ? [...raw.forbiddenConfigs]
      : [...(fallback?.forbiddenConfigs ?? [])],
    physicsRationale: raw.physicsRationale ?? fallback?.physicsRationale ?? '',
    citations: primaryCitations,
    ...(extraCitations.length > 0 ? { additionalCitations: extraCitations } : {}),
  };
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
      return presets.map((preset) => hydrateInsarStudyAreaPreset(preset));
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

function normalizeNoSentinel(raw: unknown, preserveCase = false): string {
  if (raw === null || raw === undefined) {
    return 'no';
  }
  const trimmed = String(raw).trim();
  const lower = trimmed.toLowerCase();
  if (!lower || lower === 'none' || lower === 'no') {
    return 'no';
  }
  return preserveCase ? trimmed : lower;
}

function normalizeUnwrapMethodAlias(raw: string | null | undefined): string {
  const lower = normalizeNoSentinel(raw).replace(/-/g, '_');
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
      if (normalizeNoSentinel(candidate, true) !== 'avgSpatialCoh') {
        overriddenKeys.push(key);
      }
      continue;
    }
    if (
      key === 'unwrapErrorRamp' ||
      key === 'inversionMaskDataset' ||
      key === 'tropoMethod' ||
      key === 'deramp' ||
      key === 'ionosphericDelayMethod' ||
      key === 'timeFuncPeriodic'
    ) {
      if (
        normalizeNoSentinel(candidate, key === 'inversionMaskDataset') !==
        normalizeNoSentinel(base[key], key === 'inversionMaskDataset')
      ) {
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
  locale: 'zh' | 'zh-CN' | 'en' | 'ja' = 'zh',
): string {
  const baseLabel =
    locale === 'ja'
      ? preset.labelJa
      : locale === 'en'
        ? preset.labelEn
        : preset.labelZh;
  if (!drift.hasOverrides) {
    return baseLabel;
  }
  const count = drift.overriddenKeys.length;
  if (locale === 'ja') {
    return `${baseLabel} (カスタム: ${count} 件)`;
  }
  return locale === 'en'
    ? `${baseLabel} (Custom: ${count} override${count === 1 ? '' : 's'})`
    : `${baseLabel} (已自定义 ${count} 项)`;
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
  } else if (preset === 'volcanic_deformation' && deramp === 'quadratic') {
    // Volcanic preset default is linear (per Slice 1 contract); warn only on aggressive quadratic deramp.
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

export type InsarPresetDiffSeverity = 'info' | 'guardrail';

export type InsarPresetDiffParameterKey =
  | 'networkMinCoherence'
  | 'networkTempBaseMax'
  | 'networkPerpBaseMax'
  | 'networkConnNumMax'
  | 'referenceMinCoherence'
  | 'unwrapErrorMethod'
  | 'unwrapConnCompMinArea'
  | 'unwrapErrorBridgePtsRadius'
  | 'unwrapErrorRamp'
  | 'inversionWeightFunc'
  | 'inversionMaskDataset'
  | 'inversionMaskThreshold'
  | 'minTempCoh'
  | 'shadowMask'
  | 'solidEarthTides'
  | 'ionosphericDelayMethod'
  | 'tropoMethod'
  | 'deramp'
  | 'topographicResidual'
  | 'topographicResidualPolyOrder'
  | 'residualRmsCutoff'
  | 'timeFuncPolynomial'
  | 'timeFuncPeriodic'
  | 'stepFuncDate'
  | 'hyp3Looks'
  | 'hyp3PhaseFilter';

export type InsarDiffRationaleKey =
  | 'defaultMatch'
  | 'alignToPreset'
  | 'bandTempBase'
  | 'bandPerpBase'
  | 'bandConnCompArea'
  | 'bandIonoSplitSpectrum'
  | 'bandMinTempCoh'
  | 'coseismicDerampGuard'
  | 'volcanoDerampGuard'
  | 'permafrostDerampGuard'
  | 'tropoHeightCorrGuard'
  | 'volcanoTropoWeatherRequired'
  | 'alpineShadowMaskRequired'
  | 'miningPhaseClosureGuard'
  | 'miningAliasingGuard'
  | 'coseismicStepDateRequired'
  | 'permafrostWinterBridgeInfo'
  | 'nisarAvgSpatialCohInfo';

export interface InsarPresetCurrentConfig extends Partial<InsarPresetMintPyParams> {
  stepFuncDate?: string | null;
  hyp3Looks?: string | null;
  hyp3PhaseFilter?: number | null;
  nisarApplyIonosphere?: boolean;
  sourceKind?: string | null;
}

export interface InsarPresetDiffRow {
  parameter: InsarPresetDiffParameterKey;
  currentValue: string;
  presetValue: string;
  changed: boolean;
  severity: InsarPresetDiffSeverity;
  rationale: string;
  rationaleKey: InsarDiffRationaleKey;
  rationaleValues?: Record<string, string | number>;
  rawCurrent: unknown;
  rawPreset: unknown;
}

export interface InsarPresetDiffResult {
  presetId: InsarStudyAreaPresetId;
  band: InsarRadarBand;
  rows: InsarPresetDiffRow[];
  changedCount: number;
  guardrailCount: number;
  hasGuardrailChanges: boolean;
}

function formatDiffScalar(
  value: unknown,
  nullLabel: 'unrestricted' | 'auto' | 'none' = 'none',
  unitSuffix = '',
): string {
  if (value === null || value === undefined || value === '') {
    return nullLabel;
  }
  if (typeof value === 'boolean') {
    return value ? 'yes' : 'no';
  }
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) return '—';
    const clean = Number.isInteger(value) ? String(value) : String(Number(value.toFixed(4)));
    return unitSuffix ? `${clean} ${unitSuffix}` : clean;
  }
  return unitSuffix ? `${String(value)} ${unitSuffix}` : String(value);
}

/**
 * Computes a deterministic pre-apply parameter diff between the user's current
 * configuration and a scenario preset adapted for the selected radar band.
 * Explicitly flags physical redlines (`severity: 'guardrail'`).
 */
export function computePresetParameterDiff(
  currentConfig: InsarPresetCurrentConfig,
  preset: InsarEmpiricalPresetSpec,
  band: InsarRadarBand = 'c_band',
): InsarPresetDiffResult {
  const adaptation = getBandAdaptation(preset, band);
  const target = getEffectivePresetMintPyForBand(preset, band);
  const isLBand = band === 'l_band';
  const rows: InsarPresetDiffRow[] = [];

  const pushRow = (spec: {
    parameter: InsarPresetDiffParameterKey;
    rawCurrent: unknown;
    rawPreset: unknown;
    currentValue: string;
    presetValue: string;
    changed: boolean;
    severity?: InsarPresetDiffSeverity;
    rationale: string;
    rationaleKey: InsarDiffRationaleKey;
    rationaleValues?: Record<string, string | number>;
  }) => {
    rows.push({
      parameter: spec.parameter,
      rawCurrent: spec.rawCurrent,
      rawPreset: spec.rawPreset,
      currentValue: spec.currentValue,
      presetValue: spec.presetValue,
      changed: spec.changed,
      severity: spec.severity ?? 'info',
      rationale: spec.rationale,
      rationaleKey: spec.rationaleKey,
      rationaleValues: spec.rationaleValues,
    });
  };

  const numEqual = (a: unknown, b: unknown): boolean => {
    if (a === null || a === undefined) return b === null || b === undefined;
    if (b === null || b === undefined) return false;
    return typeof a === 'number' && typeof b === 'number' && Number.isFinite(a) && Math.abs(a - b) < 1e-9;
  };

  const strEqual = (a: unknown, b: unknown): boolean =>
    String(a ?? '').trim().toLowerCase() === String(b ?? '').trim().toLowerCase();

  // 1. networkMinCoherence
  if (currentConfig.networkMinCoherence !== undefined) {
    const changed = !numEqual(currentConfig.networkMinCoherence, target.networkMinCoherence);
    pushRow({
      parameter: 'networkMinCoherence',
      rawCurrent: currentConfig.networkMinCoherence,
      rawPreset: target.networkMinCoherence,
      currentValue: formatDiffScalar(currentConfig.networkMinCoherence),
      presetValue: formatDiffScalar(target.networkMinCoherence),
      changed,
      rationale: changed ? 'Align with recommended network coherence threshold.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 2. networkTempBaseMax (band-adapted; mining lambda/4 guardrail)
  {
    const cur = currentConfig.networkTempBaseMax;
    const pre = target.networkTempBaseMax;
    const changed = cur !== undefined && !numEqual(cur, pre);
    const isMining = preset.id === 'mining_large_gradient_collapse';
    const isPermafrost = preset.id === 'permafrost_seasonal_freeze_thaw';
    const miningLimitExceeded =
      isMining &&
      pre !== null &&
      (cur === null || (typeof cur === 'number' && Number.isFinite(cur) && cur > pre));
    const permafrostCapped = isPermafrost && cur !== undefined && cur !== null;
    if (cur !== undefined || isMining || isPermafrost) {
      let severity: InsarPresetDiffSeverity = 'info';
      let rationaleKey: InsarDiffRationaleKey = changed ? 'bandTempBase' : 'defaultMatch';
      let rationale = changed
        ? `Adapted for ${adaptation.band} max temporal baseline.`
        : 'Matches recommended baseline.';
      let rationaleValues: Record<string, string | number> | undefined =
        changed && pre !== null ? { days: pre } : undefined;
      if (isMining) {
        severity = miningLimitExceeded ? 'guardrail' : 'info';
        rationaleKey = 'miningAliasingGuard';
        rationale = `Watch λ/4 aliasing ceiling (${adaptation.maxPhaseGradientCmPerPx} cm/px); escalate to POT when exceeded.`;
        rationaleValues = { limit: adaptation.maxPhaseGradientCmPerPx };
      } else if (permafrostCapped) {
        severity = 'guardrail';
        rationaleKey = 'permafrostWinterBridgeInfo';
        rationale = 'Leave temporal baseline unrestricted so winter pairs bridge summer thaw decorrelation.';
        rationaleValues = undefined;
      } else if (isPermafrost && pre === null) {
        rationaleKey = 'permafrostWinterBridgeInfo';
        rationale = 'Leave temporal baseline unrestricted so winter pairs bridge summer thaw decorrelation.';
        rationaleValues = undefined;
      }
      pushRow({
        parameter: 'networkTempBaseMax',
        rawCurrent: cur ?? null,
        rawPreset: pre,
        currentValue: cur === undefined ? '—' : formatDiffScalar(cur, 'unrestricted', 'd'),
        presetValue: formatDiffScalar(pre, 'unrestricted', 'd'),
        changed,
        severity,
        rationale,
        rationaleKey,
        rationaleValues,
      });
    }
  }

  // 3. networkPerpBaseMax (band-adapted)
  if (currentConfig.networkPerpBaseMax !== undefined) {
    const changed = !numEqual(currentConfig.networkPerpBaseMax, target.networkPerpBaseMax);
    pushRow({
      parameter: 'networkPerpBaseMax',
      rawCurrent: currentConfig.networkPerpBaseMax,
      rawPreset: target.networkPerpBaseMax,
      currentValue: formatDiffScalar(currentConfig.networkPerpBaseMax, 'unrestricted', 'm'),
      presetValue: formatDiffScalar(target.networkPerpBaseMax, 'unrestricted', 'm'),
      changed,
      rationale: changed
        ? `Adapted for ${adaptation.band} max perpendicular baseline.`
        : 'Matches recommended baseline.',
      rationaleKey: changed ? 'bandPerpBase' : 'defaultMatch',
      rationaleValues: changed ? { meters: target.networkPerpBaseMax } : undefined,
    });
  }

  // 4. networkConnNumMax
  if (currentConfig.networkConnNumMax !== undefined) {
    const changed = !numEqual(currentConfig.networkConnNumMax, target.networkConnNumMax);
    pushRow({
      parameter: 'networkConnNumMax',
      rawCurrent: currentConfig.networkConnNumMax,
      rawPreset: target.networkConnNumMax,
      currentValue: formatDiffScalar(currentConfig.networkConnNumMax, 'auto'),
      presetValue: formatDiffScalar(target.networkConnNumMax, 'auto'),
      changed,
      rationale: changed ? 'Align with recommended network connectivity.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 4b. referenceMinCoherence
  if (currentConfig.referenceMinCoherence !== undefined) {
    const changed = !numEqual(currentConfig.referenceMinCoherence, target.referenceMinCoherence);
    pushRow({
      parameter: 'referenceMinCoherence',
      rawCurrent: currentConfig.referenceMinCoherence,
      rawPreset: target.referenceMinCoherence,
      currentValue: formatDiffScalar(currentConfig.referenceMinCoherence),
      presetValue: formatDiffScalar(target.referenceMinCoherence),
      changed,
      rationale: changed
        ? 'Align with recommended reference pixel minimum coherence.'
        : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 5. unwrapErrorMethod (mining phase_closure guardrail)
  if (currentConfig.unwrapErrorMethod !== undefined) {
    const normCur = normalizeUnwrapMethodAlias(currentConfig.unwrapErrorMethod);
    const normPre = normalizeUnwrapMethodAlias(target.unwrapErrorMethod);
    const changed = normCur !== normPre;
    const isMiningClosure =
      preset.id === 'mining_large_gradient_collapse' && normCur.includes('phase_closure');
    pushRow({
      parameter: 'unwrapErrorMethod',
      rawCurrent: currentConfig.unwrapErrorMethod,
      rawPreset: target.unwrapErrorMethod,
      currentValue: formatDiffScalar(currentConfig.unwrapErrorMethod, 'none'),
      presetValue: formatDiffScalar(target.unwrapErrorMethod, 'none'),
      changed,
      severity: isMiningClosure ? 'guardrail' : 'info',
      rationale: isMiningClosure
        ? 'Avoid blind phase_closure on low-redundancy mining chains; prefer bridging.'
        : changed
          ? 'Align with recommended unwrapping error correction.'
          : 'Matches recommended baseline.',
      rationaleKey: isMiningClosure
        ? 'miningPhaseClosureGuard'
        : changed
          ? 'alignToPreset'
          : 'defaultMatch',
    });
  }

  // 6. unwrapConnCompMinArea (band-adapted 40m vs 80m GUNW)
  if (currentConfig.unwrapConnCompMinArea !== undefined) {
    const changed = !numEqual(currentConfig.unwrapConnCompMinArea, target.unwrapConnCompMinArea);
    pushRow({
      parameter: 'unwrapConnCompMinArea',
      rawCurrent: currentConfig.unwrapConnCompMinArea,
      rawPreset: target.unwrapConnCompMinArea,
      currentValue: formatDiffScalar(currentConfig.unwrapConnCompMinArea, 'none', 'px'),
      presetValue: formatDiffScalar(target.unwrapConnCompMinArea, 'none', 'px'),
      changed,
      rationale: changed
        ? `Scaled for pixel spacing and ${adaptation.band} (${target.unwrapConnCompMinArea} px).`
        : 'Matches recommended baseline.',
      rationaleKey: changed ? 'bandConnCompArea' : 'defaultMatch',
      rationaleValues: changed ? { area: target.unwrapConnCompMinArea } : undefined,
    });
  }

  // 7. unwrapErrorBridgePtsRadius
  if (currentConfig.unwrapErrorBridgePtsRadius !== undefined) {
    const changed = !numEqual(currentConfig.unwrapErrorBridgePtsRadius, target.unwrapErrorBridgePtsRadius);
    pushRow({
      parameter: 'unwrapErrorBridgePtsRadius',
      rawCurrent: currentConfig.unwrapErrorBridgePtsRadius,
      rawPreset: target.unwrapErrorBridgePtsRadius,
      currentValue: formatDiffScalar(currentConfig.unwrapErrorBridgePtsRadius, 'none', 'px'),
      presetValue: formatDiffScalar(target.unwrapErrorBridgePtsRadius, 'none', 'px'),
      changed,
      rationale: changed ? 'Align with recommended bridge radius.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 8. unwrapErrorRamp (band-adapted)
  if (currentConfig.unwrapErrorRamp !== undefined) {
    const changed =
      normalizeNoSentinel(currentConfig.unwrapErrorRamp) !==
      normalizeNoSentinel(target.unwrapErrorRamp);
    pushRow({
      parameter: 'unwrapErrorRamp',
      rawCurrent: currentConfig.unwrapErrorRamp,
      rawPreset: target.unwrapErrorRamp,
      currentValue: formatDiffScalar(normalizeNoSentinel(currentConfig.unwrapErrorRamp), 'none'),
      presetValue: formatDiffScalar(normalizeNoSentinel(target.unwrapErrorRamp), 'none'),
      changed,
      rationale: changed ? 'Align unwrap error ramp with selected band.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 9. inversionWeightFunc
  if (currentConfig.inversionWeightFunc !== undefined) {
    const changed = !strEqual(currentConfig.inversionWeightFunc, target.inversionWeightFunc);
    pushRow({
      parameter: 'inversionWeightFunc',
      rawCurrent: currentConfig.inversionWeightFunc,
      rawPreset: target.inversionWeightFunc,
      currentValue: formatDiffScalar(currentConfig.inversionWeightFunc, 'none'),
      presetValue: formatDiffScalar(target.inversionWeightFunc, 'none'),
      changed,
      rationale: changed ? 'Align with recommended inversion weighting.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 10. inversionMaskDataset (band-adapted avgSpatialCoh for L-band)
  if (currentConfig.inversionMaskDataset !== undefined) {
    const normCur = normalizeNoSentinel(currentConfig.inversionMaskDataset, true);
    const normPre = normalizeNoSentinel(target.inversionMaskDataset, true);
    const changed = normCur !== normPre;
    const isNisarHint = isLBand && changed;
    pushRow({
      parameter: 'inversionMaskDataset',
      rawCurrent: currentConfig.inversionMaskDataset,
      rawPreset: target.inversionMaskDataset,
      currentValue: formatDiffScalar(normCur, 'none'),
      presetValue: formatDiffScalar(normPre, 'none'),
      changed,
      rationale: isNisarHint
        ? 'Use avgSpatialCoh instead of temporalCoherence on zero-redundancy L-band stacks.'
        : changed
          ? 'Align with recommended mask dataset.'
          : 'Matches recommended baseline.',
      rationaleKey: isNisarHint ? 'nisarAvgSpatialCohInfo' : changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 11. inversionMaskThreshold
  if (currentConfig.inversionMaskThreshold !== undefined) {
    const changed = !numEqual(currentConfig.inversionMaskThreshold, target.inversionMaskThreshold);
    pushRow({
      parameter: 'inversionMaskThreshold',
      rawCurrent: currentConfig.inversionMaskThreshold,
      rawPreset: target.inversionMaskThreshold,
      currentValue: formatDiffScalar(currentConfig.inversionMaskThreshold),
      presetValue: formatDiffScalar(target.inversionMaskThreshold),
      changed,
      rationale: changed ? 'Align with recommended mask threshold.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 12. minTempCoh (band-adapted)
  if (currentConfig.minTempCoh !== undefined) {
    const changed = !numEqual(currentConfig.minTempCoh, target.minTempCoh);
    pushRow({
      parameter: 'minTempCoh',
      rawCurrent: currentConfig.minTempCoh,
      rawPreset: target.minTempCoh,
      currentValue: formatDiffScalar(currentConfig.minTempCoh),
      presetValue: formatDiffScalar(target.minTempCoh),
      changed,
      rationale: changed
        ? `Adjusted for coherence behavior at ${adaptation.band}.`
        : 'Matches recommended baseline.',
      rationaleKey: changed ? 'bandMinTempCoh' : 'defaultMatch',
    });
  }

  // 13. shadowMask (alpine mandatory guardrail)
  if (currentConfig.shadowMask !== undefined || preset.id === 'alpine_vegetated_landslide') {
    const cur = currentConfig.shadowMask;
    const changed = cur !== undefined && cur !== target.shadowMask;
    const isAlpineGuard =
      preset.id === 'alpine_vegetated_landslide' && cur === false;
    pushRow({
      parameter: 'shadowMask',
      rawCurrent: cur ?? null,
      rawPreset: target.shadowMask,
      currentValue: cur === undefined ? '—' : formatDiffScalar(cur),
      presetValue: formatDiffScalar(target.shadowMask),
      changed,
      severity: isAlpineGuard ? 'guardrail' : 'info',
      rationale: isAlpineGuard
        ? 'Enable layover/shadow masking on steep canyons to reject geometric artifacts.'
        : changed
          ? 'Align with recommended layover/shadow mask setting.'
          : 'Matches recommended baseline.',
      rationaleKey: isAlpineGuard ? 'alpineShadowMaskRequired' : changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 14. solidEarthTides
  if (currentConfig.solidEarthTides !== undefined) {
    const changed = currentConfig.solidEarthTides !== target.solidEarthTides;
    pushRow({
      parameter: 'solidEarthTides',
      rawCurrent: currentConfig.solidEarthTides,
      rawPreset: target.solidEarthTides,
      currentValue: formatDiffScalar(currentConfig.solidEarthTides),
      presetValue: formatDiffScalar(target.solidEarthTides),
      changed,
      rationale: changed ? 'Align with recommended solid Earth tides setting.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 15. ionosphericDelayMethod (L-band split_spectrum guardrail; never infer from NISAR flag on C-band)
  {
    const canDeriveIonoFromNisarFlag =
      currentConfig.sourceKind === 'nisar_gunw' ||
      (isLBand && currentConfig.sourceKind == null);
    const curMethod =
      currentConfig.ionosphericDelayMethod !== undefined
        ? currentConfig.ionosphericDelayMethod
        : canDeriveIonoFromNisarFlag && currentConfig.nisarApplyIonosphere !== undefined
          ? currentConfig.nisarApplyIonosphere
            ? 'split_spectrum'
            : 'no'
          : undefined;
    if (curMethod !== undefined || isLBand) {
      const normCur = curMethod !== undefined ? normalizeNoSentinel(curMethod) : undefined;
      const normPre = normalizeNoSentinel(target.ionosphericDelayMethod);
      const changed = normCur !== undefined && normCur !== normPre;
      const isIonoGuard =
        isLBand &&
        normPre === 'split_spectrum' &&
        (normCur === undefined || normCur === 'no');
      pushRow({
        parameter: 'ionosphericDelayMethod',
        rawCurrent: curMethod ?? null,
        rawPreset: target.ionosphericDelayMethod,
        currentValue: normCur === undefined ? '—' : formatDiffScalar(normCur, 'none'),
        presetValue: formatDiffScalar(normPre, 'none'),
        changed: normCur !== undefined ? changed : isIonoGuard,
        severity: isIonoGuard ? 'guardrail' : 'info',
        rationale: isIonoGuard
          ? 'L-band ionospheric delay is ~18.5x stronger; enable split_spectrum.'
          : changed
            ? 'Align ionospheric delay method with selected band.'
            : 'Matches recommended baseline.',
        rationaleKey: isIonoGuard
          ? 'bandIonoSplitSpectrum'
          : changed
            ? 'alignToPreset'
            : 'defaultMatch',
      });
    }
  }

  // 16. tropoMethod (urban/volcanic height_correlation prohibition guardrail)
  if (currentConfig.tropoMethod !== undefined) {
    const curLower = normalizeNoSentinel(currentConfig.tropoMethod);
    const preLower = normalizeNoSentinel(target.tropoMethod);
    const changed = curLower !== preLower;
    const isHeightCorrForbidden =
      (preset.id === 'urban_subsidence' || preset.id === 'volcanic_deformation') &&
      curLower === 'height_correlation';
    const isVolcanoTropoOff =
      preset.id === 'volcanic_deformation' && curLower === 'no';
    let severity: InsarPresetDiffSeverity = 'info';
    let rationaleKey: InsarDiffRationaleKey = changed ? 'alignToPreset' : 'defaultMatch';
    let rationale = changed ? 'Align with recommended tropospheric delay model.' : 'Matches recommended baseline.';
    if (isHeightCorrForbidden) {
      severity = 'guardrail';
      rationaleKey = 'tropoHeightCorrGuard';
      rationale = 'Forbid height_correlation on flat basins or volcanoes to avoid absorbing deformation.';
    } else if (isVolcanoTropoOff) {
      severity = 'guardrail';
      rationaleKey = 'volcanoTropoWeatherRequired';
      rationale = 'Weather-model troposphere correction (PyAPS/GACOS/OPERA) is required on volcanoes.';
    }
    pushRow({
      parameter: 'tropoMethod',
      rawCurrent: currentConfig.tropoMethod,
      rawPreset: target.tropoMethod,
      currentValue: formatDiffScalar(curLower, 'none'),
      presetValue: formatDiffScalar(preLower, 'none'),
      changed,
      severity,
      rationale,
      rationaleKey,
    });
  }

  // 17. deramp (coseismic / permafrost guardrails; volcanic only on quadratic so linear default stays clean)
  if (currentConfig.deramp !== undefined) {
    const curLower = normalizeNoSentinel(currentConfig.deramp);
    const preLower = normalizeNoSentinel(target.deramp);
    const changed = curLower !== preLower;
    const curNonNo = curLower !== 'no';
    let severity: InsarPresetDiffSeverity = 'info';
    let rationaleKey: InsarDiffRationaleKey = changed ? 'alignToPreset' : 'defaultMatch';
    let rationale = changed ? 'Align with recommended orbital deramp setting.' : 'Matches recommended baseline.';
    if (preset.id === 'earthquake_co_postseismic' && curNonNo) {
      severity = 'guardrail';
      rationaleKey = 'coseismicDerampGuard';
      rationale = 'Forbid deramp on coseismic/postseismic stacks to preserve far-field elastic signal.';
    } else if (preset.id === 'volcanic_deformation' && curLower === 'quadratic') {
      severity = 'guardrail';
      rationaleKey = 'volcanoDerampGuard';
      rationale = 'Avoid deramp on volcanoes so long-wavelength magma-chamber signals remain intact.';
    } else if (preset.id === 'permafrost_seasonal_freeze_thaw' && curNonNo) {
      severity = 'guardrail';
      rationaleKey = 'permafrostDerampGuard';
      rationale = 'Disable deramp on permafrost basins to retain regional thaw subsidence gradients.';
    }
    pushRow({
      parameter: 'deramp',
      rawCurrent: currentConfig.deramp,
      rawPreset: target.deramp,
      currentValue: formatDiffScalar(curLower, 'none'),
      presetValue: formatDiffScalar(preLower, 'none'),
      changed,
      severity,
      rationale,
      rationaleKey,
    });
  }

  // 18. topographicResidual
  if (currentConfig.topographicResidual !== undefined) {
    const changed = currentConfig.topographicResidual !== target.topographicResidual;
    pushRow({
      parameter: 'topographicResidual',
      rawCurrent: currentConfig.topographicResidual,
      rawPreset: target.topographicResidual,
      currentValue: formatDiffScalar(currentConfig.topographicResidual),
      presetValue: formatDiffScalar(target.topographicResidual),
      changed,
      rationale: changed ? 'Align with recommended DEM error correction setting.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 18b. topographicResidualPolyOrder
  if (currentConfig.topographicResidualPolyOrder !== undefined) {
    const changed = !numEqual(
      currentConfig.topographicResidualPolyOrder,
      target.topographicResidualPolyOrder,
    );
    pushRow({
      parameter: 'topographicResidualPolyOrder',
      rawCurrent: currentConfig.topographicResidualPolyOrder,
      rawPreset: target.topographicResidualPolyOrder,
      currentValue: formatDiffScalar(currentConfig.topographicResidualPolyOrder),
      presetValue: formatDiffScalar(target.topographicResidualPolyOrder),
      changed,
      rationale: changed
        ? 'Align with recommended DEM residual polynomial order.'
        : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 18c. residualRmsCutoff
  if (currentConfig.residualRmsCutoff !== undefined) {
    const changed = !numEqual(currentConfig.residualRmsCutoff, target.residualRmsCutoff);
    pushRow({
      parameter: 'residualRmsCutoff',
      rawCurrent: currentConfig.residualRmsCutoff,
      rawPreset: target.residualRmsCutoff,
      currentValue: formatDiffScalar(currentConfig.residualRmsCutoff),
      presetValue: formatDiffScalar(target.residualRmsCutoff),
      changed,
      rationale: changed
        ? 'Align with recommended residual RMS cutoff.'
        : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 19. timeFuncPolynomial
  if (currentConfig.timeFuncPolynomial !== undefined) {
    const changed = !numEqual(currentConfig.timeFuncPolynomial, target.timeFuncPolynomial);
    pushRow({
      parameter: 'timeFuncPolynomial',
      rawCurrent: currentConfig.timeFuncPolynomial,
      rawPreset: target.timeFuncPolynomial,
      currentValue: formatDiffScalar(currentConfig.timeFuncPolynomial),
      presetValue: formatDiffScalar(target.timeFuncPolynomial),
      changed,
      rationale: changed ? 'Align with recommended time-function polynomial order.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 20. timeFuncPeriodic
  if (currentConfig.timeFuncPeriodic !== undefined) {
    const curNorm = normalizeNoSentinel(currentConfig.timeFuncPeriodic);
    const preNorm = normalizeNoSentinel(target.timeFuncPeriodic);
    const changed = curNorm !== preNorm;
    pushRow({
      parameter: 'timeFuncPeriodic',
      rawCurrent: currentConfig.timeFuncPeriodic,
      rawPreset: target.timeFuncPeriodic,
      currentValue: formatDiffScalar(curNorm, 'none'),
      presetValue: formatDiffScalar(preNorm, 'none'),
      changed,
      rationale: changed ? 'Align with recommended periodic term.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  // 21. stepFuncDate prompt (for coseismic/volcanic)
  if (
    preset.mintpy.promptStepFuncDate &&
    (currentConfig.topographicResidual ?? target.topographicResidual) &&
    !(currentConfig.stepFuncDate ?? '').trim()
  ) {
    pushRow({
      parameter: 'stepFuncDate',
      rawCurrent: currentConfig.stepFuncDate ?? '',
      rawPreset: 'YYYYMMDD',
      currentValue: '—',
      presetValue: 'YYYYMMDD',
      changed: true,
      severity: 'guardrail',
      rationale: 'Set the mainshock date (YYYYMMDD) so step offset does not bias DEM residual fit.',
      rationaleKey: 'coseismicStepDateRequired',
    });
  }

  // 22. Optional HyP3 parameters
  if (currentConfig.hyp3Looks !== undefined && currentConfig.hyp3Looks !== null) {
    const changed = !strEqual(currentConfig.hyp3Looks, preset.hyp3.looks);
    pushRow({
      parameter: 'hyp3Looks',
      rawCurrent: currentConfig.hyp3Looks,
      rawPreset: preset.hyp3.looks,
      currentValue: formatDiffScalar(currentConfig.hyp3Looks, 'auto'),
      presetValue: formatDiffScalar(preset.hyp3.looks, 'auto'),
      changed,
      rationale: changed ? 'Align with recommended multilook factor.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }
  if (currentConfig.hyp3PhaseFilter !== undefined && currentConfig.hyp3PhaseFilter !== null) {
    const changed = !numEqual(currentConfig.hyp3PhaseFilter, preset.hyp3.phaseFilterParameter);
    pushRow({
      parameter: 'hyp3PhaseFilter',
      rawCurrent: currentConfig.hyp3PhaseFilter,
      rawPreset: preset.hyp3.phaseFilterParameter,
      currentValue: formatDiffScalar(currentConfig.hyp3PhaseFilter),
      presetValue: formatDiffScalar(preset.hyp3.phaseFilterParameter),
      changed,
      rationale: changed ? 'Align with recommended Goldstein phase filter parameter.' : 'Matches recommended baseline.',
      rationaleKey: changed ? 'alignToPreset' : 'defaultMatch',
    });
  }

  const changedCount = rows.filter((r) => r.changed).length;
  const guardrailCount = rows.filter((r) => r.severity === 'guardrail').length;
  return {
    presetId: preset.id,
    band,
    rows,
    changedCount,
    guardrailCount,
    hasGuardrailChanges: guardrailCount > 0,
  };
}
