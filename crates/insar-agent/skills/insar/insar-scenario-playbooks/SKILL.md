---
name: insar-scenario-playbooks
description: "Expert end-to-end InSAR operational playbooks for 6 geophysical scenarios (urban subsidence, alpine landslide, mining collapse, volcanic deformation, permafrost freeze-thaw, earthquake co/postseismic), synchronized with contracts/v3/insar-scenario-presets.v1.json."
license: GPL-3.0-or-later
metadata:
  author: EOStage
  title:
    zh-CN: "InSAR 六大场景专家手册"
    en: "InSAR Scenario Playbooks"
    ja: "InSAR 6シナリオ専門プレイブック"
---

# InSAR Scenario Playbooks (`insar-scenario-playbooks`)

## Purpose & Contract Synchronization
Use this skill to select the right InSAR workflow mode (`mintpy_sbas` vs. `dinsar_single_pair_or_mintpy_postseismic` + POT escalation), apply band-aware parameters, and audit physical failure modes for each of the 6 canonical geophysical archetypes defined in `contracts/v3/insar-scenario-presets.v1.json`.

## Workflow Routing Decision Tree
1. **Steady or seasonal multi-year deformation** (`urban_subsidence`, `alpine_vegetated_landslide`, `volcanic_deformation`, `permafrost_seasonal_freeze_thaw`) -> `mintpy_sbas` (`sop_03_hyp3_mintpy_sbas`).
2. **Rapid localized large-gradient extraction** (`mining_large_gradient_collapse`) -> `mintpy_sbas` with shortest-neighbor chain (`connNumMax = 2`, `tempBaseMax <= 24 d` C-band / `48 d` L-band); escalate immediately to **Pixel Offset Tracking (POT)** or single-pair L-band D-InSAR if gradient exceeds `1.38 cm/px` (C-band) or `5.96 cm/px` (L-band).
3. **Earthquake rupture** (`earthquake_co_postseismic`) -> `dinsar_single_pair_or_mintpy_postseismic`:
   - Rapid coseismic mapping (Mw >= 6.0): single-pair Asc+Desc D-InSAR bracketing the mainshock (`20x4` looks, filter `0.45`) + POT across near-field surface rupture.
   - Multi-epoch co+postseismic time series: MintPy SBAS with `deramp = no`, `solidEarthTides = yes`, `ionosphericDelay.method = no` on HyP3 C-band (`split_spectrum` only on ISCE2 `topsStack` `ionStack.h5`; NISAR GUNW pre-applies native `ionospherePhaseScreen`), `topographicResidual.stepFuncDate = <YYYYMMDD>`, and `timeFunc.log = <YYYYMMDD>,<tau_days>[,<tau_days>...]` (multiple events separated by `;`).

## Playbook 1: Urban & Alluvial Plain Subsidence (`urban_subsidence`)
- **Typical Regions**: Mexico City, Beijing Plain, San Francisco Bay, Houston.
- **Sensors**: Sentinel-1 IW VV (C-band); NISAR L-band GUNW for vegetated suburbs/farmland.
- **Key MintPy Settings**: `network.minCoherence = 0.65`, `tempBaseMax = 72 d` (C) / `120 d` (L), `reference.minCoherence = 0.85`, `unwrapError.method = bridging+phase_closure`, `connCompMinArea = 2500` (40 m) / `400` (80 m), `minTempCoh = 0.70`, `tropo = pyaps` (ERA5), `deramp = linear`, `timeFunc.polynomial = 1`, `timeFunc.periodic = 1.0`.
- **Redlines**: Never use `height_correlation` (flat basins lack elevation relief). Watch for localized rapid subsidence bowls exceeding `1.38 cm/px` (C-band).
- **Citations**: MintPy `SanFranSenDT42.txt`, EarthScope 2026 ARIA notebook, Yunjun et al. (2019).

## Playbook 2: Alpine Canyon & Vegetated Landslide (`alpine_vegetated_landslide`)
- **Typical Regions**: Jinsha River (Baige/Baihetan), Three Gorges Reservoir, Big Sur California.
- **Sensors**: NISAR L-band GSLC/GUNW preferred under forest canopy; Sentinel-1 IW Asc+Desc mandatory for slope visibility.
- **Key MintPy Settings**: HyP3 `5x1` looks, filter `0.65`; `network.minCoherence = 0.45`, `tempBaseMax = 36 d` (C) / `96 d` (L), `unwrapError.method = bridging+phase_closure`, `connCompMinArea = 500` (40 m) / `150` (80 m), `bridgePtsRadius = 15`, `unwrapError.ramp = linear`, `inversion.maskDataset = coherence` (`0.30`), `minTempCoh = 0.50` (C) / `0.60` (L), `shadowMask = yes`, `tropo = gacos` (or `pyaps`), `timeFunc.polynomial = 2`.
- **Redlines**: Strictly forbid `tropo_method = height_correlation`; never disable `shadowMask`; never leave `connCompMinArea = 2500` on small rock slopes; never rely on a single orbital track without checking layover/shadow visibility.
- **Citations**: MintPy `KirishimaAlos2DT23F2970.template`, COMET-LiCSBAS `LiCSBAS15_mask_ts.py`, Morishita et al. (2020).

## Playbook 3: Mining Large-Gradient Subsidence & Collapse (`mining_large_gradient_collapse`)
- **Typical Regions**: Shendong/Ordos Coalfield, Shanxi Mining Basin, Upper Silesia Poland.
- **Sensors**: NISAR L-band GSLC or Sentinel-1 IW 6/12-day + POT.
- **Key MintPy Settings**: HyP3 `5x1` looks, light filter `0.30`; `network.minCoherence = 0.40`, `tempBaseMax = 24 d` (C) / `48 d` (L), `connNumMax = 2`, `unwrapError.method = bridging` (no `phase_closure` on `connNumMax = 2` chains), `connCompMinArea = 400` (40 m) / `150` (80 m), `bridgePtsRadius = 15`, `weightFunc = coh`, `maskDataset = coherence` (`0.25`), `minTempCoh = 0.45`, `residualRMS.cutoff = 4.0`, `timeFunc.polynomial = 2`.
- **Redlines**: Do not allow long temporal baselines (`> 24 d` C-band / `> 48 d` L-band); do not run `phase_closure` on low-redundancy chains; escalate to POT whenever gradient exceeds `1.38 cm/px` (C-band) or `5.96 cm/px` (L-band).
- **Citations**: EarthScope 2026 NISAR MintPy notebook, MintPy Discussion #1033.

## Playbook 4: Volcanic Inflation, Deflation & Eruption (`volcanic_deformation`)
- **Typical Regions**: Fernandina Galapagos, Kilauea Hawaii, Campi Flegrei Italy, Changbaishan.
- **Sensors**: Sentinel-1 IW Asc+Desc; NISAR L-band GUNW for vegetated flanks.
- **Key MintPy Settings**: HyP3 `10x2` looks, filter `0.55`; `network.minCoherence = 0.60`, `tempBaseMax = 60 d` (C) / `120 d` (L), `unwrapError.method = bridging+phase_closure`, `connCompMinArea = 1000` (40 m) / `250` (80 m), `unwrapError.ramp = linear`, `minTempCoh = 0.65`, `shadowMask = yes`, `tropo = pyaps` (or `gacos`), `deramp = linear`, prompt `topographicResidual.stepFuncDate` for eruptions/dike intrusions.
- **Redlines**: Strictly forbid `tropo_method = height_correlation` (erases elevation-correlated summit inflation); never disable tropospheric correction or `shadowMask` on high-relief edifices.
- **Citations**: MintPy `FernandinaSenDT128.txt`, MintPy `GalapagosAlosAT133.template`.

## Playbook 5: Alpine & Arctic Permafrost Freeze-Thaw (`permafrost_seasonal_freeze_thaw`)
- **Typical Regions**: Qinghai-Tibet Engineering Corridor (Beiluhe/Wudaoliang), North Slope Alaska.
- **Sensors**: NISAR L-band GUNW; Sentinel-1 IW 6/12-day + annual winter-to-winter bridging pairs.
- **Key MintPy Settings**: HyP3 `10x2` looks, filter `0.65`; `network.minCoherence = 0.45`, leave `tempBaseMax` unrestricted so ~365 d winter-to-winter pairs bridge summer thaw decorrelation, `unwrapError.method = bridging+phase_closure`, `inversion.maskDataset = coherence` (`0.30`), `minTempCoh = 0.45` (C) / `0.55` (L), `shadowMask = yes`, `solidEarthTides = yes`, `tropo = pyaps`, `deramp = no`, `timeFunc.polynomial = 1`, `timeFunc.periodic = 1.0,0.5`.
- **Redlines**: Never enable `deramp != no`; do not estimate multi-year secular permafrost degradation from stacks shorter than `2.0 years` (C-band) or `1.5 years` (L-band); audit fading-signal closure bias (`avg_phase_bias_rad <= 1.0`).
- **Citations**: ASF OpenSARLab `S1_Seasonal_SBAS.ipynb`, COMET-LiCSBAS `LiCSBAS15_mask_ts.py`.

## Playbook 6: Coseismic & Postseismic Deformation (`earthquake_co_postseismic`)
- **Typical Regions**: 2019 Ridgecrest CA, 2023 Kahramanmaras Turkey, 2021 Maduo Qinghai.
- **Sensors**: Sentinel-1 IW Asc+Desc; NISAR L-band GUNW + POT.
- **Key MintPy Settings**: HyP3 `20x4` looks, filter `0.45`; `network.minCoherence = 0.60`, `tempBaseMax = 60 d` (C) / `120 d` (L), `unwrapError.method = bridging`, `connCompMinArea = 2500` (40 m) / `400` (80 m), `minTempCoh = 0.65`, `shadowMask = yes`, `solidEarthTides = yes`, `ionosphericDelay.method = no` on HyP3 C-band (`split_spectrum` only on ISCE2 `topsStack` `ionStack.h5`; NISAR GUNW pre-applies native `ionospherePhaseScreen`), `tropo = pyaps`, `deramp = no`, prompt `topographicResidual.stepFuncDate` and `timeFunc.log`.
- **Redlines**: Strictly forbid `deramp != no` (erases elastic coseismic field); never run blind `phase_closure` across surface-rupturing faults without `stepFuncDate`; add POT across near-field decorrelated rupture zones.
- **Citations**: MintPy `RidgecrestSenDT71.txt`, EarthScope 2026 NISAR MintPy notebook, Staniewicz et al. (2024).

## Verification & Quality Gates
1. Verify zero `critical` physical warnings from `evaluate_preset_physical_warnings` before launching inversion.
2. Confirm L-band runs enable native NISAR GUNW `ionospherePhaseScreen` pre-subtraction (or ISCE2 `split_spectrum` when `ionStack.h5` is present) and scaled `connCompMinArea` for 80 m GUNW posting.
3. For `HYP3_GAMMA` stacks lacking `_conncomp`, confirm `bridging+phase_closure` is cleanly downgraded to `phase_closure` and documented in provenance.
