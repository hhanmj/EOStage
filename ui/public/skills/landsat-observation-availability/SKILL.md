---
name: landsat-observation-availability
description: "Dual-engine Landsat Collection 2 Level-2 observation availability workflow: credential-free local Python MPC STAC annual archive_scene_count with L4-L9 operational-year pruning, plus fail-closed CloudGEE QA_PIXEL per-pixel clear_observation_count."
license: GPL-3.0-or-later
compatibility: Track 1 (archive_scene_count) needs Python 3.9+ stdlib and network access to Microsoft Planetary Computer STAC. Track 2 (clear_observation_count) requires an authorized CloudGEE runtime.
allowed-tools:
  - geo_compute
  - skill_read
metadata:
  author: EOStage
  version: "1.0.0"
---

# Landsat Observation Availability (Dual-Engine Route A)

Audit multi-decadal Landsat Collection 2 Level-2 (`landsat-c2-l2`) temporal coverage over a study AOI before downloading archives or pairing optical time series with InSAR deformation.

This skill strictly separates two scientifically distinct metrics and never conflates them:
- **`archive_scene_count` (Track 1 — Local Python / Anonymous MPC STAC)**: Number of archived Collection 2 scenes intersecting the AOI per mission and year. Always stamped `is_derived_statistics=true` and `is_clear_observation_count=false`.
- **`clear_observation_count` (Track 2 — CloudGEE `QA_PIXEL` Bitmask)**: True per-pixel count of cloud-free, shadow-free, non-fill observations computed over the image stack. **Strictly fail-closed** when GEE credentials are absent.

## Trigger Conditions

Activate when a user asks:
- How many Landsat 4–9 scenes cover an AOI across a multi-year period (e.g., 1985–2026) and which years have mission gaps.
- What is the true per-pixel clear (cloud-free) Landsat observation count over a study region.
- Whether optical temporal density is sufficient to complement an InSAR displacement or land-cover change study.

## Track 1: Credential-Free Annual `archive_scene_count` (MPC STAC)

In packaged EOStage builds, bundled skill scripts are embedded inside the application binary rather than unpacked on disk. Call `skill_read` on `landsat-observation-availability` for `scripts/landsat_mpc_availability.py`, then choose the execution mode that matches network availability:
- **Online execution (live MPC STAC queries)**: Run `scripts/landsat_mpc_availability.py` in a network-enabled local or ACP Python environment (targeting anonymous Microsoft Planetary Computer STAC `https://planetarycomputer.microsoft.com/api/stac/v1/search`, collection `landsat-c2-l2`).
- **Offline built-in `geo_compute` sandbox (`NetworkPolicy::Deny`)**: Built-in `geo_compute` blocks outbound network calls (`EOSTAGE_NETWORK_DENIED`), so only use `geo_compute(workspace_id=..., script_rel_path="scripts/landsat_mpc_availability.py", script_content=<source>, args=[...])` when analyzing pre-fetched local STAC pages (e.g., `--stac-pages-json <local_file>`) or post-processing previously downloaded CSV/JSON outputs in `Zone-W`.

```bash
# Run in an online local/ACP Python environment for live MPC STAC queries
# (or in offline geo_compute with pre-fetched --stac-pages-json)
python3 scripts/landsat_mpc_availability.py \
  --bbox 103.5 30.2 104.2 30.8 \
  --start-year 1984 \
  --end-year 2025 \
  --max-cloud 30 \
  --out-csv Zone-W/landsat_archive_availability.csv \
  --out-json Zone-W/landsat_archive_availability.json
```

Engineering & scientific rules enforced by the script:
1. **L4–L9 Operational-Year Pruning (>60% fewer STAC calls)**:
   - `landsat-4`: `1982..1993`
   - `landsat-5`: `1984..2012`
   - `landsat-7`: `1999..2024`
   - `landsat-8`: `2013..present`
   - `landsat-9`: `2021..present`
   Only operational `(mission, year)` pairs are queried, cutting redundant requests by >60% over 1982–2026 and avoiding HTTP 429 rate limits.
2. **Inclusive UTC Year Windows**: Each annual query spans `YYYY-01-01T00:00:00Z/YYYY-12-31T23:59:59Z`.
3. **Optional Local Polygon Intersection**: Pass `--aoi-geojson <path>` to filter STAC bbox hits against the exact AOI polygon footprint locally.
4. **Honest Metadata Header**: Output CSV and JSON explicitly record `metric="archive_scene_count"`, `is_derived_statistics=true`, and `is_clear_observation_count=false`.

## Track 2: Per-Pixel `clear_observation_count` (CloudGEE `QA_PIXEL`)

### Fail-Closed Credential Gate (Non-Negotiable)

If Google Earth Engine (`CloudGEE`) credentials and project configuration are **not** active:
- **STOP immediately** with error code **`GEE_ACCOUNT_REQUIRED_NO_APPROXIMATION`**.
- **NEVER approximate** per-pixel clear observation counts from scene-level `eo:cloud_cover` percentages (for example, `scene_count * (1 - cloud_cover/100)` is physically invalid because cloud cover is spatially non-uniform and ignores Landsat 7 SLC-off scan-line gaps and fill borders).
- Offer Track 1 (`archive_scene_count`) explicitly labeled as scene-intersection count only.

### Authorized `CloudGEE` `QA_PIXEL` Bitmask Protocol

When `CloudGEE` is configured, compute `clear_observation_count` across USGS Collection 2 Level-2 (`LANDSAT/LT04/C02/T1_L2`, `LT05`, `LE07`, `LC08`, `LC09`) using bit-exact `QA_PIXEL` masking:
- **Basic Clear Mask**: Exclude Bit 0 (Fill), Bit 3 (Cloud), and Bit 4 (Cloud Shadow):
  `qa.bitwiseAnd((1 << 0) | (1 << 3) | (1 << 4)).eq(0)`
- **Strict Clear Mask (recommended for mountain/snow/cirrus regions)**: Also exclude Bit 1 (Dilated Cloud), Bit 2 (Cirrus), Bit 5 (Snow, if vegetation/bare-ground target), and require `QA_RADSAT.eq(0)`:
  `qa.bitwiseAnd((1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4)).eq(0).And(radsat.eq(0))`
- Sum the binary clear mask across the filtered collection, clip strictly to `working_aoi`, cast to `uint16`, tag output metadata `derived_statistics=true` and `metric=clear_observation_count`, and export to `Zone-W`.

## Deliverable & Verification Protocol

- Track 1 deliverables: annual mission-by-year CSV with metadata header, JSON summary (including pruned vs queried request count), and optional Matplotlib stacked-bar + total-line chart in `Zone-W`.
- Track 2 deliverables: single-band `uint16` GeoTIFF (`clear_observation_count`), valid-pixel summary (`min`, `median`, `p10`, `max`, `zero_clear_fraction`), and QA mask mode record (`Basic` vs `Strict`).
- Verify `is_clear_observation_count` is `false` for Track 1 and `true` only for `QA_PIXEL`-masked Track 2 outputs.

## Known Limitations

- `archive_scene_count` counts intersecting scene footprints rather than valid pixels: high scene counts over WRS-2 path/row overlap zones or Landsat 7 SLC-off dates (post-2003-05-31) do not guarantee gap-free pixel coverage.
- Scene-level `eo:cloud_cover` metadata summarizes the entire WRS-2 scene and can strongly over- or under-estimate cloudiness over a small sub-scene AOI.
- Microsoft Planetary Computer STAC archives focus on Collection 2 Level-2 scenes and may lag newly acquired USGS Level-1 scenes by several days; Track 1 cannot run inside a network-disabled offline sandbox without pre-fetched STAC metadata.
- `QA_PIXEL` cloud/snow flags can misclassify bright urban roofs, salt flats, or glaciated alpine peaks, so Track 2 clear counts should be sanity-checked against quicklooks in high-albedo terrain.

## Boundaries

- **Auth prerequisites**: Track 1 (`archive_scene_count`) requires no authentication and queries public Microsoft Planetary Computer STAC over HTTPS; Track 2 (`clear_observation_count`) requires user-configured Google Earth Engine OAuth credentials and fails closed with `GEE_ACCOUNT_REQUIRED_NO_APPROXIMATION` if unconfigured.
- **Out of scope**: Do not use to approximate per-pixel clear counts from scene cloud percentages, to bulk-download full Landsat reflectance bands, or to bypass GEE authentication checks.
