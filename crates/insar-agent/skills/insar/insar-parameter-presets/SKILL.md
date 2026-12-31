---
name: insar-parameter-presets
description: "Declarative C-band (Sentinel-1) and L-band (NISAR/ALOS-2) empirical parameter presets for HyP3/ISCE2/MintPy across 6 geophysical deformation scenarios, synchronized with contracts/v3/insar-scenario-presets.v1.json."
license: GPL-3.0-or-later
metadata:
  author: EOStage
  title:
    zh-CN: "InSAR 参数预设"
    en: "InSAR Parameter Presets"
    ja: "InSAR パラメータプリセット"
---

# InSAR Parameter Presets (`insar-parameter-presets`)

## Authoritative Single Source of Truth
All parameter defaults, radar-band adaptations, validity boundaries, and failure warnings in this skill are strictly synchronized with `contracts/v3/insar-scenario-presets.v1.json` (`eostage.insar.scenario_presets.v1`). Never invent ad-hoc MintPy or HyP3 values when a canonical scenario preset applies.

## Radar Band Physical Scaling (C-Band vs. L-Band)
| Physical Property | C-Band (Sentinel-1 IW) | L-Band (NISAR / ALOS-2) | Engineering Impact |
|---|---|---|---|
| Wavelength ($\lambda$) | `0.05546576 m` (~5.55 cm) | `0.2384035 m` (~23.84 cm) | L-band is ~4.3x longer, improving canopy & snow penetration |
| Phase Aliasing Ceiling ($\lambda / 4$ per px) | `1.38 cm/px` | `5.96 cm/px` | Escalate to Pixel Offset Tracking (POT) above this gradient |
| Ionospheric Sensitivity ($\propto \lambda^2$) | Low (`ionosphericDelay.method = no` on HyP3; `split_spectrum` only with ISCE2 `topsStack` `ionStack.h5`) | ~18.5x stronger (NISAR GUNW `ionospherePhaseScreen` pre-subtraction or ISCE2 `split_spectrum`) | Mandatory ionospheric correction for L-band; never emit `split_spectrum` on `processor = hyp3` |
| Spatial Posting `connCompMinArea` | 40 m HyP3 posting (400–2500 px) | 80 m NISAR GUNW posting (150–400 px) | Scale `connCompMinArea` down by ~4x–6x when moving from 40 m to 80 m |
| Temporal / Perp Baseline Tolerance | Shorter ($B_\perp \le 150\text{--}200\text{ m}$) | Longer ($B_\perp \le 500\text{--}600\text{ m}$) | Wider L-band baseline envelope preserves network connectivity |

## Canonical 6-Scenario Parameter Matrix
| Preset ID | Workflow Mode | HyP3 Looks / Filter | `tempBaseMax` (C / L) | `minCoherence` / `minTempCoh` (C / L) | `unwrapError.method` | `tropo` / `deramp` / `SET` | `timeFunc` |
|---|---|---|---|---|---|---|---|
| `urban_subsidence` | `mintpy_sbas` | `10x2` / `0.50` | `72 d` / `120 d` | `0.65` / `0.70` (C & L) | `bridging+phase_closure` | `pyaps` / `linear` / `no` | `poly=1`, `periodic=1.0` |
| `alpine_vegetated_landslide` | `mintpy_sbas` | `5x1` / `0.65` | `36 d` / `96 d` | `0.45` / `0.50` (C) `0.60` (L) | `bridging+phase_closure` | `gacos` / `linear` / `no` | `poly=2` |
| `mining_large_gradient_collapse` | `mintpy_sbas` | `5x1` / `0.30` | `24 d` / `48 d` (`connNumMax=2`) | `0.40` / `0.45` (C & L) | `bridging` | `pyaps` / `linear` / `no` | `poly=2`, `rmsCutoff=4.0` |
| `volcanic_deformation` | `mintpy_sbas` | `10x2` / `0.55` | `60 d` / `120 d` | `0.60` / `0.65` (C & L) | `bridging+phase_closure` | `pyaps` / `linear` / `no` | `poly=1`, prompt `stepFuncDate` |
| `permafrost_seasonal_freeze_thaw` | `mintpy_sbas` | `10x2` / `0.65` | Unrestricted (winter bridge) | `0.45` / `0.45` (C) `0.55` (L) | `bridging+phase_closure` | `pyaps` / `no` / `yes` | `poly=1`, `periodic=1.0,0.5` |
| `earthquake_co_postseismic` | `dinsar_single_pair_or_mintpy_postseismic` | `20x4` / `0.45` | `60 d` / `120 d` | `0.60` / `0.65` (C & L) | `bridging` | `pyaps` / `no` / `yes` | `poly=1`, prompt `stepFuncDate` + `log` |

## Mandatory Physical Redlines & Validity Boundaries
1. **Fringe Aliasing (`INSAR_WARN_FRINGE_ALIASING_POT_REQUIRED`)**: Whenever deformation gradient exceeds `1.38 cm/px` (C-band) or `5.96 cm/px` (L-band), phase unwrapping aliases physically; escalate to Pixel Offset Tracking (POT) or L-band shortest baselines.
2. **No `height_correlation` on Volcanoes, Urban Basins, or Alpine Landslides (`INSAR_WARN_HEIGHT_CORRELATION_FORBIDDEN`)**: Volcanic summit inflation and alpine creep correlate with topography; flat urban basins lack elevation dynamic range. Always use `pyaps` (ERA5), `gacos`, or `opera`.
3. **No `deramp` on Earthquakes or Permafrost (`INSAR_WARN_DERAMP_REMOVES_REGIONAL_SIGNAL`)**: Tectonic elastic lobes and regional permafrost basins span the radar frame; `mintpy.deramp = no` and `mintpy.solidEarthTides = yes` are mandatory.
4. **Steep-Terrain Shadow Mask (`INSAR_WARN_SHADOW_MASK_DISABLED`)**: Keep `mintpy.networkInversion.shadowMask = yes` on `alpine_vegetated_landslide` and `volcanic_deformation`.
5. **HYP3_GAMMA Missing `_conncomp` Guard (`INSAR_WARN_CONNCOMP_MISSING_DOWNGRADE`)**: If SNAPHU `_conncomp*.tif` layers are absent, downgrade `bridging+phase_closure` to `phase_closure` and surface a warning rather than running blind bridging.
6. **Strict `.cfg` Whitelist**: Only whitelisted values (`no`, `linear`, `quadratic`, `pyaps`, `gacos`, `opera`, `split_spectrum`, `var`/`fim`/`coh`, `YYYYMMDD`, positive finite numbers, and MintPy 1.6+ semicolon-separated `timeFunc.log` clauses `YYYYMMDD,tau1[,tau2];...`) are allowed; reject any control characters, newlines, `=`, `#`, or unpermitted `;`.

## Stop Criteria
- Stop and re-classify the study area if the requested parameters violate a `critical` redline without an explicit physical justification.
- Stop and request missing context (sensor band, mainshock date for `stepFuncDate`, or stack duration for permafrost) before emitting production configs.

## Verification Protocol
- Confirm emitted `smallbaselineApp.cfg` keys match the selected scenario ID and radar band (`C-band` vs `L-band`).
- Check temporal coherence (`temporalCoherence.h5`), residual RMS (`rms_timeseriesResidual_ramp.txt`), and connected-component coverage before interpreting velocities.

## Authoritative Citations
- Yunjun et al. (2019), MintPy: https://doi.org/10.1016/j.cageo.2019.104331
- Morishita et al. (2020), LiCSBAS: https://doi.org/10.3390/rs12030424
- Staniewicz et al. (2024), Dolphin: https://doi.org/10.21105/joss.06997
- MintPy Official Templates & Defaults: https://github.com/insarlab/MintPy/blob/main/src/mintpy/defaults/smallbaselineApp.cfg
- ASF HyP3 Documentation: https://hyp3-docs.asf.alaska.edu/
- MintPy Documentation: https://mintpy.readthedocs.io/
- ISCE2 Framework: https://github.com/isce-framework/isce2
