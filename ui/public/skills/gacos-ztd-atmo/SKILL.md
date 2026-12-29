---
name: gacos-ztd-atmo
description: "Plans time-matched GACOS zenith total delay (ZTD) tropospheric correction requests from SAR acquisition timestamps and imports delivered GACOS archives with spatial/temporal coverage verification."
license: MIT
metadata:
  author: EOStage
---

# GACOS Tropospheric Delay Correction Planning & Import

## Purpose

Tropospheric water vapor stratification and turbulence frequently mask slow tectonic, volcanic, or land subsidence signals ($1\text{–}10\text{ cm}$ in L/C/X-band interferograms). GACOS (Generic Atmospheric Correction Online Service for InSAR) provides high-resolution Zenith Total Delay (ZTD) maps combining ECMWF HRES and GNSS stations.

## Protocol

1. Extract exact UTC sensing mid-times (`HH:MM` UTC) and bounding box (`[W, E, S, N]` with $0.1^\circ$ margin) from the selected SAR stack.
2. Deduplicate acquisition dates while validating that UTC time-of-day remains consistent across the same relative orbit (`Path`).
3. When importing delivered GACOS `.tar.gz` / `.zip` archives, verify `.ztd` / `.ztd.rsc` or GeoTIFF grid extent and date completeness against every interferometric epoch.

## Known Limitations

- GACOS zenith total delay maps mitigate topography-correlated stratified troposphere well, but struggle with localized turbulent water-vapor cells, convective storms, and sparse GNSS station coverage.
- GACOS delivery relies on asynchronous upstream queue generation and email/job turnaround, so immediate real-time availability is not guaranteed for newly acquired SAR scenes.
- Applying GACOS requires exact UTC acquisition-time matching and incidence-angle projection (`ZTD / cos(theta)`); omitting reference-point subtraction leaves constant offsets.

## Boundaries

- **Auth prerequisites**: Submitting a GACOS request requires GACOS account credentials configured in desktop settings; importing delivered GACOS archives needs no network credentials.
- **Out of scope**: Do not use for synchronous catalog searches, for generating synthetic zenith delays, or for unwrapping interferograms.
