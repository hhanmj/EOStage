---
name: sar-insar-textbook
description: "Synthetic Aperture Radar (SAR) & Interferometric SAR (InSAR) engineering textbook and guardrail cookbook: Doppler/LOS imaging geometry, D-InSAR baseline and SNAPHU/MCF unwrapping, MintPy SBAS/PS configuration & error diagnosis, official displacement/interferogram product boundaries (COMET-LiCSAR, ARIA GUNW, OPERA DISP-S1, EGMS, ASF HyP3), high-latitude DEM limits, and POEORB/GACOS/ERA5 mitigation."
license: Apache-2.0
metadata:
  author: EOStage
---

# SAR Physics & InSAR Time-Series Cookbook (`sar-insar-textbook`)

## Trigger

Activate this skill whenever designing, explaining, validating, or troubleshooting SAR radiometry, D-InSAR interferometry, phase unwrapping (SNAPHU/MCF), SBAS/PS time-series inversion (MintPy), LOS decomposition, or official InSAR product selection in EOStage.

## Inputs & Units

- **AOI Reference**: `working_aoi` or `context_aoi`, plus latitude bounds (critical for `SRTM` / `NASADEM` $60^\circ\text{N}\text{–}56^\circ\text{S}$ limit).
- **Geometry & Baselines**: Flight direction (`ASCENDING`/`DESCENDING`), relative orbit (`pathNumber`), incidence angle $\theta$, height of ambiguity $h_a$ ($\text{m}$), perpendicular baseline $B_\perp$ ($\text{m}$), temporal baseline $B_t$ ($\text{days}$).
- **Physical Outputs**: Radar backscatter ($\sigma^0/\gamma^0$, $\text{dB}$ vs linear power), wrapped/unwrapped phase ($\text{rad}$), coherence $\gamma \in [0, 1]$, Line-of-Sight (LOS) displacement ($\text{mm}$ or $\text{mm/yr}$), vs vertical + east-west decomposed components.

## Progressive Disclosure Reference Index

Call `skill_read(skill_id="sar-insar-textbook", file_path=...)` or `skill_read(skill_id="sar-insar-textbook", query=...)` on demand:

| Reference File | Core Methodology & Guardrails | Companion / Ecosystem Tools |
|---|---|---|
| `references/sar-geometry-radiometry.md` | Right-looking slant-range geometry, layover/foreshortening/shadow angles, $\sigma^0 / \gamma^0$ RTC, multi-looking & Refined Lee speckle filtering | `search_start`, `dem-datum-conversion`, `nisar-rslc-subset` |
| `references/dinsar-phase-unwrapping.md` | Five-component phase model, ambiguity height $h_a$, baseline selection ($B_\perp < 150\text{ m}$), coherence $\gamma$, Goldstein filtering, SNAPHU / MCF unwrapping | `Sentinel-1 IW SLC`, `ALOS-2`, `NISAR RSLC` |
| `references/sbas-ps-timeseries.md` | SBAS SVD & network connectivity, PS amplitude dispersion ($D_A < 0.25$), triangular phase closure QC, reference selection, LOS-to-vertical decomposition | `radar-satellite-analysis`, `COMET-LiCSAR`, `ARIA GUNW` |
| `references/atmospheric-orbit-error-mitigation.md` | Precise orbits (`AUX_POEORB` / `NISAR_OE`), ramp estimation, GACOS ZTD & ERA5 stratified delay correction, IONEX ionosphere & GNSS calibration | `s1-precise-orbit`, `gacos-ztd-atmo` |
| `references/insar-products-selection-boundaries.md` | Raw stacks vs on-demand (`ASF HyP3` 14d expiry) vs unwrapped stacks (`COMET-LiCSAR`, `ARIA GUNW`) vs pre-inverted Level-3 (`OPERA DISP-S1`, `EGMS` L2A/L2B/L3), high-latitude DEM limits, LOS semantics | Official open InSAR catalog selection |
| `references/mintpy-snaphu-guardrails.md` | MintPy/SNAPHU pitfalls: underscore `unwrapError.method` naming, `connCompMinArea` silent-skip trap, `weightFunc` vs `maskDataset`, `keepMinSpanTree = yes`, and source-level error diagnosis table | `MintPy` / `SNAPHU` troubleshooting |
| `references/asf-burst-safe-compatibility.md` | Immutable ASF `SLC-BURST` raw assets vs generated SAFE, ISCE2/GAMMA/GMTSAR/SNAP compatibility, post-conversion three-way range-width checks, atomic generated-XML repair, and non-destructive `local2safe` invocation | `ASF HyP3` cloud burst recipes vs local SAFE conversion |

## Hard Data-Preparation & Scientific Invariants

1. **Precision Orbit Discipline**: Use `AUX_RESORB` only within 20 days of Sentinel-1 sensing when `AUX_POEORB` is unpublished; switch to `AUX_POEORB` as soon as available (`s1-precise-orbit`).
2. **Ellipsoidal DEM & High-Latitude Ceiling**: `SRTMGL1` and `NASADEM` exist only between **$60^\circ\text{N}$ and $56^\circ\text{S}$** (year-2000 elevation). Use **Copernicus DEM GLO-30** or **AW3D30** at high latitudes or recent-change terrain, and always convert orthometric DEMs (`EGM96`/`EGM2008`) to **WGS84 ellipsoidal heights** via `dem-datum-conversion`.
3. **Never Confuse Product Stages**: Do not re-run SBAS time-series inversion on pre-inverted Level-3 displacement products (`OPERA DISP-S1`, `EGMS` L2A/L2B/L3), and never mosaic or compare `EGMS L2A Basic` across separate local processing units.
4. **LOS Is Not Vertical**: Never report single-track LOS velocity as pure vertical subsidence where horizontal motion (strike-slip faults, landslides) is active; require ascending + descending decomposition or GNSS tie-in.
5. **NISAR Byte-Range Subsetting**: Prefer `nisar-rslc-subset` (`_SUBSET.h5`) when downloading large NISAR HDF5 products over localized AOIs.
6. **ASF Burst vs. SAFE Boundary**: Raw ASF `SLC-BURST` GeoTIFF/XML pairs are immutable and are not standard ESA SAFE inputs for ISCE2, GAMMA, GMTSAR, or SNAP. Follow `references/asf-burst-safe-compatibility.md` for non-destructive conversion, then check three-way range-width alignment and normalize XML only in the generated `*.SAFE/` directory before local processor execution, or route ready-to-invert outputs to ASF HyP3 Cloud.

## Failure & Stop Conditions

- Refuse to combine `ASCENDING` and `DESCENDING` scenes into a single interferometric stack or treat uncalibrated `EGMS L2A` values as continental-scale absolute velocities.
- Stop and surface exact configuration causes when `conncomp` layers are missing, `PhaseClosure` / `MintPy` errors match known failure signatures in `references/mintpy-snaphu-guardrails.md`, or target terrain falls outside `SRTM` latitude bounds.
- Fail closed before ASF burst conversion if raw source preservation cannot be guaranteed. After conversion, fail closed before local processor execution from generated `*.SAFE/` when `samplesPerBurst != ImageWidth` or a required XML field is missing; never mutate the raw downloaded assets or hide a generated-SAFE geometry mismatch by patching only one annotation.

## Deliverable & Verification Protocol

Include in technical responses:
1. Recommended input data stage (raw SLC, unwrapped stack, or pre-inverted Level-3 product) and explicit DEM/orbit prerequisites.
2. Verified parameter guardrails (`Bperp`, `connCompMinArea`, `weightFunc`/`maskDataset`, LOS vs decomposed components).
3. Grounded source-level remediation steps if diagnosing MintPy/SNAPHU failures.

## Known Limitations

- Phase unwrapping (SNAPHU/MCF) can suffer integer $2\pi$ cycle jumps across low-coherence corridors, water bodies, dense vegetation, or rapid coseismic gradients exceeding $\lambda / 4$ per pixel; always verify closure phase and connected components.
- Single-track LOS velocity cannot separate vertical and horizontal motion without multi-geometry (ascending + descending) decomposition or external GNSS constraints, and polar-orbit SAR has weak sensitivity to North-South displacement.
- Tropospheric delay models (ERA5, GACOS, OPERA) reduce stratified elevation-correlated delay effectively but leave residual turbulent atmospheric noise that can mimic transient deformation.

## Boundaries

- **Auth prerequisites**: The textbook guidance needs no credentials; following its download steps requires the provider credentials named in each section, such as Earthdata or GACOS login.
- **Out of scope**: Do not use to promise unsupported products such as continental HH Sentinel-1 acquisitions, to replace the actual InSAR processor, or to fabricate unwrapped phases.
