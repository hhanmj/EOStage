---
name: eo-raster-change
description: "Offline windowed multi-band optical spectral indices (NDVI, NDWI, NBR) and bi-temporal change detection with radiometric scale/offset double-correction guards (PHY-OPT-001), zero-denominator NoData masking, strict multi-epoch grid alignment rejection (PHY-CRS-004), and lineage sidecar emission."
license: GPL-3.0-or-later
compatibility: Requires Python 3.9+ (stdlib + optional NumPy for core radiometric/index/change math; rasterio optional for windowed GeoTIFF/COG I/O) inside geo_compute.
allowed-tools:
  - geo_inspect
  - geo_compute
  - skill_read
metadata:
  author: EOStage
  version: "1.0.0"
---

# Optical Raster Indices & Change Detection

Compute radiometrically calibrated spectral indices (`NDVI`, `NDWI`, `NBR`) and aligned bi-temporal difference maps (`delta_index = T2 - T1`) offline inside `geo_compute` using memory-bounded windowed reads.

## Trigger Conditions

Activate whenever a user wants to:
- Apply sensor-specific reflectance scaling (`sentinel2_l2a_pb04`, `sentinel2_l2a_pre2022`, `landsat_c2_l2`, or `reflectance_ready`) while preventing accidental double-correction.
- Compute chunked/windowed `NDVI`, `NDWI`, or `NBR` across large local GeoTIFF rasters without loading full scenes into RAM.
- Perform bi-temporal change detection with strict grid alignment verification, mutual valid mask reporting, and Otsu / `mean ± k * std` threshold sensitivity.

## Execution Protocol (`scripts/eo_raster_change.py`)

In packaged EOStage builds, bundled skill scripts are embedded inside the application binary rather than unpacked on disk. To materialize and run `scripts/eo_raster_change.py` atomically inside the offline `geo_compute` sandbox:
1. Call `skill_read` on `eo-raster-change` for `scripts/eo_raster_change.py`.
2. Call `geo_compute(workspace_id=..., script_rel_path="scripts/eo_raster_change.py", script_content=<verbatim source from skill_read>, args=[...])`.
3. Write all deliverables into `Zone-W` (e.g., `Zone-W/change_run`):

```bash
# Bi-temporal NDVI change detection from Sentinel-2 L2A PB>=04.00 DN stacks
python3 scripts/eo_raster_change.py change \
  --t1-a Zone-R/s2_2024_b08_nir.tif \
  --t1-b Zone-R/s2_2024_b04_red.tif \
  --t2-a Zone-R/s2_2025_b08_nir.tif \
  --t2-b Zone-R/s2_2025_b04_red.tif \
  --index ndvi \
  --sensor sentinel2_l2a_pb04 \
  --k-sigma 2.0 \
  --out-dir Zone-W/change_run

# Single-epoch NBR from Landsat Collection 2 Level-2
python3 scripts/eo_raster_change.py index \
  --band-a Zone-R/lc09_b05_nir.tif \
  --band-b Zone-R/lc09_b07_swir2.tif \
  --index nbr \
  --sensor landsat_c2_l2 \
  --out-dir Zone-W/nbr_run
```

Band mapping:
- `ndvi`: `band-a = NIR`, `band-b = Red` (`(NIR - Red) / (NIR + Red)`)
- `ndwi`: `band-a = Green`, `band-b = NIR` (`(Green - NIR) / (Green + NIR)`)
- `nbr`: `band-a = NIR`, `band-b = SWIR2` (`(NIR - SWIR2) / (NIR + SWIR2)`)

## Scientific & Statistical Guardrails

1. **Radiometric Calibration & Double-Correction Guard (`PHY-OPT-001`)**
   - `sentinel2_l2a_pb04`: `(DN - 1000.0) / 10000.0` (ESA Processing Baseline >= 04.00 `BOA_ADD_OFFSET`).
   - `sentinel2_l2a_pre2022`: `DN / 10000.0`.
   - `landsat_c2_l2`: `DN * 0.0000275 - 0.2`.
   - `reflectance_ready`: pass-through with physical range check `[-0.2, 1.6]`.
   - Refuses to apply DN scaling/offset when valid input values already lie strictly within `[-0.2, 1.6]` (preventing double-correction corruption) unless explicitly overridden with `--allow-low-dn`.

2. **Zero-Denominator & NoData Safety (`PHY-OPT-002` & `PHY-OPT-003`)**
   - Output arrays use explicit `float32` `nodata = -9999.0` (never `0.0`).
   - Cells where `|band_a + band_b| < 1e-12` or either input is `NoData`/`NaN`/`Inf` are written as `nodata` (never silently converted to `0.0`).
   - Physical `0.0` (e.g., equal reflectance in both bands) is preserved as valid `0.0`.

3. **Strict Multi-Epoch Grid Alignment (`PHY-CRS-004`)**
   - Verifies identical CRS, `(height, width)` shape, and 6-parameter affine transform within `1e-9` tolerance before differencing. Misaligned rasters fail closed instead of silently slicing overlapping arrays.

4. **Windowed Memory Budget & Change Sensitivity**
   - Processes GeoTIFF rasters block-by-block bounded by `EOSTAGE_MAX_MEMORY_MB` (clamped chunk hint `16..128 MiB`).
   - Computes mutual valid coverage fraction, Otsu threshold, and `mu ± k * sigma` thresholds with `k - 0.5` and `k + 0.5` sensitivity pixel fractions for downstream accuracy assessment.

## Known Limitations

- Requires pre-registered, cloud-masked local rasters; pass `--t1-mask` / `--t2-mask` or pre-mask `SCL`/`QA_PIXEL` clouds and shadows before computing change statistics.
- Otsu thresholding assumes a roughly bimodal difference histogram and can over-segment near-zero homogeneous scenes; always compare against `mu ± k * sigma` sensitivity output.
- Direct GeoTIFF reading/writing requires `rasterio` in the active compute environment; pure-math calibration, index, and threshold routines run with stdlib or NumPy alone.

## Boundaries

- **Auth prerequisites**: No credentials or network access are required; operates solely on local staged rasters in `Zone-R`.
- **Out of scope**: Do not use for online STAC downloads, atmospheric correction of L1C TOA radiance, or unaligned multi-sensor mosaicking without prior reprojection/resampling.
