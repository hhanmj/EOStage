---
name: nisar-rslc-subset
description: "Plans and executes client-derived HTTP Range subsetting on remote NISAR L1/L2 HDF5 and ALOS-2 products over an AOI polygon without downloading full multi-decagigabyte granules."
license: MIT
metadata:
  author: EOStage
---

# NISAR RSLC & HDF5 HTTP Range Subsetting

## Purpose

Full NISAR L-band / S-band RSLC HDF5 granules frequently exceed $20\text{–}60\text{ GB}$. When an InSAR study targets a specific fault segment, landslide, or urban basin, EOStage's client-derived HDF5 HTTP Range engine reads only the HDF5 B-tree metadata prefix and fetches the exact chunk byte ranges intersecting the working AOI.

## Scientific Authority Rules

1. **Pre-Range Authority Freeze**:
   - Before issuing science chunk HTTP Range requests, freeze the source granule identity (`SHA-256` / `CMR concept ID`), effective AOI geometry digest, selected frequency (`A` or `B`), and polarizations (`HH`, `HV`, `VV`, `VH`, `RH`, `RV`).
2. **Client-Derived Provenance**:
   - Output HDF5 and sidecar JSON must explicitly record `derived_identity_authority = client_derived` so downstream pipelines never confuse a spatial subset with the full archive granule.

## Registered NASA ASF L-Band Collections

Both EOStage search routes—the Agent/Workbench typed `search_start` route (`science.nisar.l.rslc.provisional.v1`) and the multi-product `nisar_products` route—automatically query **Validated** (`_V1`, CRID `P05036`, spec `1.6.0`) and **Provisional** (`_PROVISIONAL_V1`, CRID `P05023`, spec `1.5.0`) collections on NASA ASF CMR, deduplicating overlapping acquisitions and preferring Validated. Always call `search_start` directly with `science.nisar.l.rslc.provisional.v1` (or `nisar_products` for L1/L2/L3 variants) without assuming post-2026-10-21 data is missing:

- **Active Validated (`2025-09 .. present`, CRID `P05036`)**: `NISAR_L1_RSLC_V1` (`C3622236985-ASF`), `NISAR_L2_GSLC_V1` (`C3622244601-ASF`), `NISAR_L2_GCOV_V1` (`C3622241360-ASF`), `NISAR_L2_GUNW_V1` (`C3622247503-ASF`), `NISAR_L2_GOFF_V1` (`C3622250865-ASF`), `NISAR_L1_RIFG_V1` (`C3622229381-ASF`), `NISAR_L1_RUNW_V1` (`C3622237369-ASF`), `NISAR_L1_ROFF_V1` (`C3622241997-ASF`).
- **Historical Provisional (`2025-10 .. 2026-10-21`, CRID `P05023`)**: `NISAR_L1_RSLC_PROVISIONAL_V1` (`C2853145197-ASF`) and corresponding `*_PROVISIONAL_V1` L1/L2 collections.
- **L3 Soil Moisture (`SME2`)**: `NISAR_L3_SME2_PROVISIONAL_V1` (`C2854344945-ASF`) remains active through the present (carrying `P05036` granules); `NISAR_L3_SME2_V1` is not yet published on CMR.
- Never infer release tier from `_PR_` in a NISAR granule filename (`PR` means science Product in both Validated and Provisional collections); always derive tier from CMR collection identity.

## Known Limitations

- Remote HDF5 HTTP Range subsetting requires valid NASA Earthdata credentials and range-capable endpoints; small AOIs intersecting large internal HDF5 chunks still transfer full intersecting chunks.
- Early-mission NISAR `Provisional` collections remain under calibration/validation and must never be presented as final `Validated` science products without explicit maturity caveats.
- Subsetting extracts radar-coordinate complex arrays and geolocation grids without performing interferometric coregistration, unwrapping, or geocoding; downstream InSAR tools must respect preserved metadata subtrees.

## Boundaries

- **Auth prerequisites**: Remote NISAR and ALOS-2 HTTP Range access requires NASA Earthdata credentials; subsetting granules that are already local needs none.
- **Out of scope**: Do not use for full-granule bulk downloads, for Sentinel-1 burst extraction, or for interferometric processing.
